// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What an MP4 file (M4A, 3GP, MOV) says about its tracks, without reading their audio. What it is for is the samples that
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
    let mut source = Source::new(reader);
    let end = source.length()?;
    let mut tracks = Vec::new();
    let Some((_, start, moov)) =
        boxes(&mut source, 0, end).find(|b| b.as_ref().is_ok_and(|b| &b.0 == b"moov")).transpose()?
    else {
        return Err(Error::Invalid("that is not an MP4 file"));
    };
    let inside: Vec<_> = boxes(&mut source, start, moov).collect::<Result<_>>()?;
    let mut movie_timescale = 0;
    for (kind, start, end) in inside {
        match &kind {
            b"mvhd" => movie_timescale = times(source.bytes(start, 32)?)?.0,
            b"trak" => {
                let mut track = Track::default();
                read_track(&mut source, start, end, &mut track, 3)?;
                tracks.push(track);
            }
            _ => {}
        }
    }
    tracks.iter_mut().for_each(|t| t.movie_timescale = movie_timescale);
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
