// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What an MP4 file (M4A, 3GP, MOV) says about its tracks, without giving their audio. What it is for is the samples that
//! the encoder added at the start and at the end, which are in the edit list and many readers ignore.
//!
//! Written from ISO/IEC 14496-12 (clause 8).
//!
//! ```no_run
//! for track in nepantla_codecs::mp4::tracks(std::fs::File::open("song.m4a")?)? {
//!     println!("track {}: {:?}", track.id, track.trim());
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#[cfg(feature = "amr")]
use std::io::{ErrorKind, SeekFrom};
use std::io::{Read, Seek};

use crate::source::Source;
use crate::{Error, Result};

/// A track of the file
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track {
    /// Its number
    pub id: u32,
    /// What it has: `soun` is audio
    pub handler: [u8; 4],
    /// How it is coded: `mp4a`, `alac`, `ac-3`…
    pub codec: [u8; 4],
    /// How many units a second has. In audio it is almost always the sample rate
    pub timescale: u32,
    /// How long it is, in those units. 0 if it does not say it, as in files made of fragments
    pub duration: u64,
    /// The edit list
    pub edits: Vec<Edit>,
    /// The units of the length of an edit, which are the ones of the whole file
    movie_timescale: u32,
}

/// A part of the track that is heard
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edit {
    /// How long, in the units of the file. 0 is until the end, in files made of fragments
    pub duration: u64,
    /// Where it starts, in the units of the track. `None` is silence
    pub start: Option<u64>,
    /// Whether it is at the normal speed
    pub normal_speed: bool,
}

/// The samples that are not of the audio, in the units of the track
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Trim {
    /// At the start
    pub delay: u64,
    /// At the end. `None` if it is not known, because the file does not say how long it is
    pub padding: Option<u64>,
}

impl Track {
    /// What the encoder added, if the edit list only takes out the start and the end, which is how they say it
    pub fn trim(&self) -> Option<Trim> {
        let mut edits = self.edits.iter().filter_map(|e| e.start.map(|start| (start, e)));
        let (delay, edit) = edits.next().filter(|(_, e)| e.normal_speed)?;
        if edits.next().is_some() {
            return None;
        }
        if self.duration == 0 {
            return Some(Trim { delay, padding: None });
        }
        let left = self.duration.checked_sub(delay).filter(|left| *left > 0)?;
        // The units of the file are often milliseconds: if it matches what is left but for the rounding, there is nothing
        // more to take out
        let (scale, movie) = (self.timescale as u128, self.movie_timescale.max(1) as u128);
        let wanted = (edit.duration as u128 * scale / movie).min(u64::MAX as u128) as u64;
        let rounding = scale.div_ceil(movie) as u64;
        let whole = edit.duration == 0 || wanted.saturating_add(rounding) >= left;
        Some(Trim { delay, padding: Some(if whole { 0 } else { left - wanted }) })
    }
}

/// The tracks of a file
pub fn tracks<R: Read + Seek>(reader: R) -> Result<Vec<Track>> {
    let all = read_tracks(&mut Source::new(reader))?;
    Ok(all.into_iter().map(|(track, ..)| track).collect())
}

/// The tracks, and where what each one has inside starts and ends
fn read_tracks<R: Read + Seek>(source: &mut Source<R>) -> Result<Vec<(Track, u64, u64)>> {
    let end = source.length()?;
    let mut tracks = Vec::new();
    let Some((_, start, moov)) =
        boxes(source, 0, end).find(|b| b.as_ref().is_ok_and(|b| &b.0 == b"moov")).transpose()?
    else {
        return Err(Error::Invalid("that is not an MP4 file"));
    };
    let inside: Vec<_> = boxes(source, start, moov).collect::<Result<_>>()?;
    let mut movie_timescale = 0;
    for (kind, start, end) in inside {
        match &kind {
            b"mvhd" => movie_timescale = times(source.bytes(start, 32)?)?.0,
            b"trak" => {
                let mut track = Track::default();
                read_track(source, start, end, &mut track, 3)?;
                tracks.push((track, start, end));
            }
            _ => {}
        }
    }
    tracks.iter_mut().for_each(|(t, ..)| t.movie_timescale = movie_timescale);
    Ok(tracks)
}

/// `levels`: how much further down it goes. What is wanted is three below the track (`mdia`, `minf`, `stbl`), and a wrong file
/// can go down until there is no stack
fn read_track<R: Read + Seek>(
    source: &mut Source<R>,
    start: u64,
    end: u64,
    track: &mut Track,
    levels: u32,
) -> Result<()> {
    let inside: Vec<_> = boxes(source, start, end).collect::<Result<_>>()?;
    for (kind, start, end) in inside {
        match &kind {
            // The ones that only have others inside
            b"edts" | b"mdia" | b"minf" | b"stbl" if levels > 0 => read_track(source, start, end, track, levels - 1)?,
            b"tkhd" => {
                let data = source.bytes(start, 24)?;
                track.id = number(data, if data.first() == Some(&1) { 20 } else { 12 })?;
            }
            b"mdhd" => (track.timescale, track.duration) = times(source.bytes(start, 32)?)?,
            b"hdlr" => track.handler = number(source.bytes(start, 12)?, 8)?.to_be_bytes(),
            // The first one of the ways it is coded: its size and its type
            b"stsd" => track.codec = number(source.bytes(start, 16)?, 12)?.to_be_bytes(),
            b"elst" => {
                // No one has more than a few of them
                let data = source.bytes(start, (end - start).min(64 * 1024) as usize)?;
                let (long, count) = (data.first() == Some(&1), number(data, 4)?);
                let entries = data[8..].chunks_exact(if long { 20 } else { 12 }).take(count as usize);
                track.edits = entries.map(|entry| edit(entry, long)).collect::<Result<_>>()?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn edit(entry: &[u8], long: bool) -> Result<Edit> {
    let (duration, start, rate) = if long {
        (long_number(entry, 0)?, long_number(entry, 8)? as i64, number(entry, 16)?)
    } else {
        (number(entry, 0)? as u64, number(entry, 4)? as i32 as i64, number(entry, 8)?)
    };
    Ok(Edit { duration, start: u64::try_from(start).ok(), normal_speed: rate == 1 << 16 })
}

/// `mvhd` and `mdhd` start in the same way: the units of a second and how many there are
fn times(data: &[u8]) -> Result<(u32, u64)> {
    if data.first() == Some(&1) {
        Ok((number(data, 20)?, Some(long_number(data, 24)?).filter(|d| *d != u64::MAX).unwrap_or(0)))
    } else {
        Ok((number(data, 12)?, Some(number(data, 16)?).filter(|d| *d != u32::MAX).unwrap_or(0) as u64))
    }
}

fn number(data: &[u8], at: usize) -> Result<u32> {
    data.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]])).ok_or(Error::Truncated)
}

fn long_number(data: &[u8], at: usize) -> Result<u64> {
    Ok((number(data, at)? as u64) << 32 | number(data, at + 4)? as u64)
}

/// The boxes from a place to another one: the type of each one, and where what it has inside starts and ends
fn boxes<R: Read + Seek>(
    source: &mut Source<R>,
    mut at: u64,
    end: u64,
) -> impl Iterator<Item = Result<([u8; 4], u64, u64)>> + '_ {
    std::iter::from_fn(move || {
        if at + 8 > end {
            return None;
        }
        let header = match source.bytes(at, 16) {
            Ok(header) => header,
            Err(e) => {
                at = end;
                return Some(Err(e));
            }
        };
        let (Ok(short), Ok(kind)) = (number(header, 0), number(header, 4)) else { return None };
        let (start, size) = match short {
            0 => (8, end - at),
            1 => (16, long_number(header, 8).unwrap_or(0)),
            size => (8, size as u64),
        };
        if size < start {
            at = end;
            return None;
        }
        let from = at;
        at = at.saturating_add(size).min(end);
        Some(Ok((kind.to_be_bytes(), (from + start).min(at), at)))
    })
}

/// What a track has, one sample after another, as if it was a file of its own. What is not in an MP4 is read as it is
#[cfg(feature = "amr")]
pub(crate) struct Samples<R> {
    reader: R,
    /// Where each piece starts in what is given, and where in the file. `None`: all of the file
    pieces: Option<Vec<(u64, u64)>>,
    /// How much there is to give
    length: u64,
    at: u64,
}

#[cfg(feature = "amr")]
impl<R: Read + Seek> Samples<R> {
    /// A file that is not an MP4
    pub fn whole(reader: R) -> Self {
        Self { reader, pieces: None, length: 0, at: 0 }
    }

    /// The first track that is coded in one of these ways, and which one it is. `None` if there is not any
    pub fn of_track(reader: R, codecs: &[[u8; 4]]) -> Result<Option<([u8; 4], Self)>> {
        let mut source = Source::new(reader);
        let found = read_tracks(&mut source)?.into_iter().find(|(t, ..)| codecs.contains(&t.codec));
        let Some((track, mut start, mut end)) = found else { return Ok(None) };
        for wanted in [b"mdia", b"minf", b"stbl"] {
            let inside: Vec<_> = boxes(&mut source, start, end).collect::<Result<_>>()?;
            (_, start, end) = inside.into_iter().find(|b| &b.0 == wanted).ok_or(Error::Invalid("an MP4 track"))?;
        }
        let file = source.length()?;
        let (mut pieces, mut length) = (Vec::new(), 0);
        for (from, size) in chunks(&mut source, start, end)? {
            // If the file is cut short, up to where it is
            let size = size.min(file.saturating_sub(from));
            // Damaged, many can be in the same place: all of them can not be more than the file
            if size > file - length {
                break;
            }
            if size > 0 {
                pieces.push((length, from));
                length += size;
            }
        }
        Ok(Some((track.codec, Self { reader: source.into_inner(), pieces: Some(pieces), length, at: 0 })))
    }
}

/// Where each chunk of a track is and how many bytes it has, from its `stbl` (8.7)
#[cfg(feature = "amr")]
fn chunks<R: Read + Seek>(source: &mut Source<R>, start: u64, end: u64) -> Result<Vec<(u64, u64)>> {
    let (mut sizes, mut groups, mut places) = (Vec::new(), Vec::new(), Vec::new());
    let (mut same, mut count) = (0, 0);
    let inside: Vec<_> = boxes(source, start, end).collect::<Result<_>>()?;
    for (kind, start, end) in inside {
        if ![b"stsz", b"stsc", b"stco", b"co64"].contains(&&kind) {
            continue;
        }
        if end - start > LARGEST {
            return Err(Error::Unsupported("an MP4 with a table that is too large"));
        }
        let data = source.bytes(start, (end - start) as usize)?;
        let table = |from: usize, size: usize| data.get(from..).unwrap_or(&[]).chunks_exact(size);
        match &kind {
            b"stsz" => {
                (same, count) = (number(data, 4)? as u64, number(data, 8)? as u64);
                if same == 0 {
                    sizes = table(12, 4).map(|x| number(x, 0)).take(count as usize).collect::<Result<_>>()?;
                    count = sizes.len() as u64;
                }
            }
            b"stsc" => {
                let entries = table(8, 12).take(number(data, 4)? as usize);
                groups = entries.map(|x| Ok((number(x, 0)? as u64, number(x, 4)? as u64))).collect::<Result<_>>()?;
            }
            b"stco" => {
                let entries = table(8, 4).take(number(data, 4)? as usize);
                places = entries.map(|x| Ok(number(x, 0)? as u64)).collect::<Result<_>>()?;
            }
            _ => {
                let entries = table(8, 8).take(number(data, 4)? as usize);
                places = entries.map(|x| long_number(x, 0)).collect::<Result<_>>()?;
            }
        }
    }
    let (mut all, mut sample, mut group) = (Vec::with_capacity(places.len()), 0u64, 0);
    for (i, place) in (1..).zip(places) {
        // Each group is for the chunks from its first one, counted from 1, until that of the next group
        while groups.get(group + 1).is_some_and(|(first, _)| *first <= i) {
            group += 1;
        }
        let Some((_, samples)) = groups.get(group) else { break };
        let to = sample.saturating_add(*samples).min(count);
        let size = match same {
            0 => sizes[sample as usize..to as usize].iter().map(|x| *x as u64).sum(),
            same => (to - sample) * same,
        };
        all.push((place, size));
        sample = to;
    }
    Ok(all)
}

/// The largest table that is read. One of AMR has 4 bytes for each 20 ms, or fewer: this is days
#[cfg(feature = "amr")]
const LARGEST: u64 = 64 << 20;

#[cfg(feature = "amr")]
impl<R: Read + Seek> Read for Samples<R> {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        let Some(pieces) = &self.pieces else { return self.reader.read(to) };
        if self.at >= self.length || to.is_empty() {
            return Ok(0);
        }
        let i = pieces.partition_point(|(start, _)| *start <= self.at) - 1;
        let (start, place) = pieces[i];
        let end = pieces.get(i + 1).map_or(self.length, |(next, _)| *next);
        let count = to.len().min((end - self.at).min(usize::MAX as u64) as usize);
        self.reader.seek(SeekFrom::Start(place + (self.at - start)))?;
        let read = self.reader.read(&mut to[..count])?;
        self.at += read as u64;
        Ok(read)
    }
}

#[cfg(feature = "amr")]
impl<R: Read + Seek> Seek for Samples<R> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        if self.pieces.is_none() {
            return self.reader.seek(to);
        }
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
            SeekFrom::End(by) => self.length.checked_add_signed(by),
        };
        self.at = at.ok_or(ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}
