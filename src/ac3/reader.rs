// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::io::{Read, Seek};

use super::{AccessUnits, Decoder, FrameHeader, Options};
use crate::source::Source;
use crate::{AudioBuffer, Channels, Error, Result};

/// How much is looked at to find an access unit. The largest one is a bit more than the half: nine frames of 4 KB
const WINDOW: usize = 72 * 1024;

/// How many units there are between two of the index, when it has to have their places
const STEP: u64 = 32;

/// Reads a raw file (`.ac3`, `.eac3`, `.ec3`)
pub struct Reader<R> {
    source: Source<R>,
    decoder: Decoder,
    header: FrameHeader,
    channels: Channels,
    /// To put the samples in other channels
    spare: Vec<f32>,
    index: Index,
    /// Samples in the file
    frames: u64,
    /// The first sample of the next unit, and where it is
    next: u64,
    at: u64,
    /// The first sample to give
    from: u64,
}

enum Index {
    /// All the units have the same size, from the first one, which is at `start`
    Even { start: u64, size: u64 },
    /// Where one of each [`STEP`] is, and its first sample
    Places(Vec<(u64, u64)>),
}

/// An access unit of the file
struct Unit {
    at: u64,
    size: usize,
    header: FrameHeader,
}

impl Unit {
    /// If it is not where it was expected, the samples that would fit in between
    fn lost(&self, expected: u64) -> u64 {
        let size = self.size as u64;
        (self.at - expected + size / 2) / size * self.header.frames as u64
    }
}

impl<R: Read + Seek> Reader<R> {
    /// Opens a file. It goes through all of it only if its frames have different sizes, as at 44.1 kHz
    pub fn open(reader: R) -> Result<Self> {
        Self::with_options(reader, Options::default())
    }

    /// The same, with other options
    pub fn with_options(reader: R, options: Options) -> Result<Self> {
        let mut source = Source::new(reader);
        let length = source.length()?;
        let first = unit_at(&mut source, 0, WINDOW as u64)?.ok_or(Error::Invalid("that is not an AC-3 file"))?;
        let mut channels = Channels::NONE;
        let (index, frames) = match even(&mut source, &first, length, &mut channels)? {
            Some(count) => {
                (Index::Even { start: first.at, size: first.size as u64 }, count * first.header.frames as u64)
            }
            None => {
                let (mut places, mut count, mut frames, mut at) = (Vec::new(), 0, 0, first.at);
                while let Some(unit) = unit_at(&mut source, at, length)? {
                    frames += unit.lost(at);
                    widen(&mut channels, source.bytes(unit.at, unit.size)?);
                    if count % STEP == 0 {
                        places.push((unit.at, frames));
                    }
                    count += 1;
                    frames += unit.header.frames as u64;
                    at = unit.at + unit.size as u64;
                }
                (Index::Places(places), frames)
            }
        };
        let decoder = Decoder::with_options(options);
        let (header, at) = (first.header, first.at);
        Ok(Self { source, decoder, header, channels, spare: Vec::new(), index, frames, next: 0, at, from: 0 })
    }

    /// The header of the first frame
    pub fn header(&self) -> &FrameHeader {
        &self.header
    }

    /// The channels of everything that comes out. They can change in the middle of a file, as in what is recorded from a
    /// broadcast: they are the ones of the access unit with the most of them, and the others are put in these
    pub fn channels(&self) -> Channels {
        self.channels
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
            let end = self.source.length()?;
            let Some(unit) = unit_at(&mut self.source, self.at, end)? else {
                self.next = self.frames;
                return Ok(None);
            };
            let start = match self.index {
                Index::Even { start, .. } => unit.lost(start),
                Index::Places(_) => self.next + unit.lost(self.at),
            };
            self.at = unit.at;
            let before = self.position();
            // Before the place of a jump, nothing is lost
            if start > std::mem::replace(&mut self.next, start) && self.position() > before {
                return Err(Error::Invalid("frames that can not be read"));
            }
            self.at += unit.size as u64;
            self.next += unit.header.frames as u64;
            // The transform needs the unit before the one of a jump, and nothing else
            if self.next + unit.header.frames as u64 <= self.from {
                continue;
            }
            let decoded = self.decoder.decode(self.source.bytes(unit.at, unit.size)?).map(|_| ());
            if self.from < self.next {
                decoded?;
                let out = &mut self.decoder.out;
                if out.sample_rate != self.header.sample_rate {
                    return Err(Error::Unsupported("another sample rate in the same file"));
                }
                out.rearrange(self.channels, &mut self.spare);
                out.samples.drain(..self.from.saturating_sub(start) as usize * out.channels.count());
                return Ok(Some(&self.decoder.out));
            }
        }
        Ok(None)
    }

    /// Goes to a sample: the next ones will be from it on, the same as without the jump, except for the noise that some
    /// files ask for, which is random
    pub fn seek(&mut self, frame: u64) -> Result<()> {
        self.decoder.reset();
        self.from = frame.min(self.frames);
        let length = self.header.frames as u64;
        (self.at, self.next) = match &self.index {
            Index::Even { start, size } => {
                let unit = (self.from / length).saturating_sub(1);
                (start + unit * size, unit * length)
            }
            Index::Places(places) => {
                let target = self.from.saturating_sub(length);
                places[places.partition_point(|(_, frame)| *frame <= target).saturating_sub(1)]
            }
        };
        Ok(())
    }
}

/// The next access unit from a place on, if it starts before `end`
fn unit_at<R: Read + Seek>(source: &mut Source<R>, mut at: u64, end: u64) -> Result<Option<Unit>> {
    while at < end {
        let window = source.bytes(at, WINDOW)?;
        let mut units = AccessUnits::new(window);
        match units.next() {
            Some(unit) => {
                let before = window.len() - units.remaining().len() - unit.len();
                if before == 0 {
                    return Ok(Some(Unit { at, size: unit.len(), header: FrameHeader::parse(unit)? }));
                }
                // Again from there, because the end of the window could have cut it
                at += before as u64;
            }
            None if window.len() < WINDOW => break,
            None => at += WINDOW as u64 / 2,
        }
    }
    Ok(None)
}

/// How many units there are, if all of them seem to have the size of the first one. It looks at the channels of some of them
fn even<R: Read + Seek>(
    source: &mut Source<R>,
    first: &Unit,
    length: u64,
    channels: &mut Channels,
) -> Result<Option<u64>> {
    let count = (length - first.at) / first.size as u64;
    let (mut looked, mut right) = (0, 0);
    // At the start, along the file, and at the end, further and further back
    let along = (1..9).flat_map(|i| (0..3).map(move |j| count * i / 9 + j));
    let spots = (0..8).chain(along).chain((0..6).filter_map(|i| count.checked_sub(1 << i)));
    for spot in spots.filter(|spot| *spot < count) {
        let at = first.at + spot * first.size as u64;
        let unit = source.bytes(at, first.size)?;
        let like = |h: &FrameHeader| (h.frame_size, h.frames) == (first.header.frame_size, first.header.frames);
        looked += 1;
        if FrameHeader::parse(unit).is_ok_and(|h| h.starts_unit() && like(&h)) {
            right += 1;
            widen(channels, unit);
        } else if unit_at(source, at, length)?
            .is_some_and(|next| next.size != first.size || (next.at - first.at) % first.size as u64 != 0)
        {
            // Not only damaged: from some place on they have another size, or are not where they would be
            return Ok(None);
        }
    }
    // Some of them can be damaged
    Ok((4 * right >= 3 * looked).then_some(count))
}

/// Leaves the channels of an access unit, if they are more
fn widen(most: &mut Channels, unit: &[u8]) {
    let channels = channels(unit);
    if channels.count() > most.count() {
        *most = channels;
    }
}

/// All the channels of an access unit, with the ones that its dependent frames add
fn channels(mut unit: &[u8]) -> Channels {
    let (mut all, mut first) = (Channels::NONE, true);
    while let Ok(h) = FrameHeader::parse(unit) {
        if !first && h.stream_type != super::StreamType::Dependent {
            break;
        }
        (all, first) = (all | h.channels, false);
        unit = unit.get(h.frame_size..).unwrap_or(&[]);
    }
    all
}
