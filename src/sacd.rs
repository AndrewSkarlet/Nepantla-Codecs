// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The image of a Super Audio CD (`.iso`): its index, its tracks and the frames of its audio, which are not decoded here.
//!
//! A disc has an area in stereo, and it can have another one with more channels. The frames of each one are plain DSD, or
//! are compressed with DST, which this library does not decode.
//!
//! There is no public specification of how these discs are written. What is here was worked out from the data of two of
//! them, one of each kind, and what those did not have is not known: see the README.
//!
//! ```no_run
//! use nepantla_codecs::sacd::{Coding, Reader};
//!
//! let mut reader = Reader::open(std::fs::File::open("disc.iso")?)?;
//! for track in &reader.areas()[0].tracks {
//!     println!("{} from {} to {}", track.title, track.start, track.start + track.frames);
//! }
//! if reader.areas()[0].coding == Coding::Dsd {
//!     while let Some(frame) = reader.next_frame()? {
//!         println!("frame {}: {} bytes of DSD", frame.number, frame.data.len());
//!     }
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::fmt;
use std::io::{Read, Seek};
use std::ops::Range;

use crate::source::Source;
use crate::{Channels, Error, Result};

/// Samples of one bit in a second, in each channel
pub const SAMPLE_RATE: u32 = 2_822_400;

/// Frames in a second, in any area. All the times are in frames
pub const FRAMES_PER_SECOND: u32 = 75;

/// Bytes of each channel in a frame, before it is compressed
pub const FRAME_BYTES: usize = 4704;

const SECTOR: usize = 2048;

/// Where the index of the disc is, and its two copies
const MASTER: [u64; 3] = [510, 520, 530];

/// After this many sectors without a frame, there are no more
const LONGEST_GAP: u64 = 64;

/// How the frames of an area are
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coding {
    /// Plain DSD: a byte of each channel in turn, with the first sample in the highest bit
    Dsd,
    /// Compressed without loss with DST
    Dst,
}

/// A text of the disc
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Text {
    /// As it is written
    pub bytes: Vec<u8>,
    /// The number that the disc gives to the way it is written. 2 is ISO 8859-1, and the discs that were looked at also have 7
    pub charset: u8,
}

impl Text {
    /// There is nothing
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

/// What can be read: with another way to write it than the ones that are known, only what is ASCII or UTF-8
impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (std::str::from_utf8(&self.bytes), self.charset) {
            (Ok(text), _) => f.write_str(text),
            (Err(_), 2 | 7) => self.bytes.iter().try_for_each(|b| write!(f, "{}", *b as char)),
            (Err(_), _) => f.write_str(&String::from_utf8_lossy(&self.bytes)),
        }
    }
}

/// What the disc says of itself. What it does not say is empty
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Disc {
    /// Title of the album
    pub album: Text,
    /// Artist of the album
    pub artist: Text,
    /// Who published it
    pub publisher: Text,
    /// Its copyright
    pub copyright: Text,
    /// Title of this disc, if the album has more than one
    pub title: Text,
    /// Year, month and day
    pub date: Option<(u16, u8, u8)>,
}

/// A track of an area
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track {
    /// Its title
    pub title: Text,
    /// Who plays it
    pub performer: Text,
    /// Its first frame, from the start of the area
    pub start: u64,
    /// How many it has. There can be some between two tracks that are not of any of them
    pub frames: u64,
    /// The code of the recording
    pub isrc: Option<String>,
}

/// A mix of the disc
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Area {
    /// How many channels it has
    pub channel_count: usize,
    /// Which ones, in the order that the frames have them. [`Channels::NONE`] if it is not known
    pub channels: Channels,
    /// How its frames are
    pub coding: Coding,
    /// How many frames it says that it has
    pub frames: u64,
    /// Its tracks
    pub tracks: Vec<Track>,
    /// The sectors of its audio
    sectors: Range<u64>,
}

/// A frame: 1/75 s of all the channels
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    /// Which one of the area it is
    pub number: u64,
    /// As the disc has it
    pub data: &'a [u8],
}

/// Reads the image of a disc, with sectors of 2048 bytes or of 2064, which are the same with something around
pub struct Reader<R> {
    sectors: Sectors<R>,
    disc: Disc,
    areas: Vec<Area>,
    current: usize,
    /// The next sector, and the packets of the one before that have not been used
    next: u64,
    sector: Vec<u8>,
    packets: std::vec::IntoIter<Packet>,
    /// The frame that is expected
    position: u64,
    frame: Vec<u8>,
}

/// A piece of a sector
#[derive(Clone)]
struct Packet {
    /// The number of the frame that starts here
    starts: Option<u64>,
    is_audio: bool,
    data: Range<usize>,
}

struct Sectors<R> {
    source: Source<R>,
    /// From one to the next, and what each one has before its data
    stride: u64,
    before: u64,
}

impl<R: Read + Seek> Sectors<R> {
    /// Finds how long they are, and the index of the disc
    fn open(reader: R) -> Result<(Self, u64)> {
        let mut sectors = Self { source: Source::new(reader), stride: 0, before: 0 };
        for (stride, before) in [(2048, 0), (2064, 12)] {
            (sectors.stride, sectors.before) = (stride, before);
            for place in MASTER {
                if sectors.has(place, b"SACDMTOC")? {
                    return Ok((sectors, place));
                }
            }
        }
        Err(Error::Invalid("that is not the image of a Super Audio CD"))
    }

    fn get(&mut self, sector: u64) -> Result<&[u8]> {
        let at = sector * self.stride + self.before;
        let data = self.source.bytes(at, SECTOR)?;
        if data.len() == SECTOR {
            Ok(data)
        } else {
            Err(Error::Truncated)
        }
    }

    fn has(&mut self, sector: u64, name: &[u8; 8]) -> Result<bool> {
        match self.get(sector) {
            Ok(data) => Ok(data.starts_with(name)),
            Err(Error::Truncated) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// How many whole ones the file has
    fn count(&mut self) -> Result<u64> {
        let length = self.source.length()?;
        Ok((length + self.stride).saturating_sub(self.before + SECTOR as u64) / self.stride)
    }
}

/// Whether it is the image of a Super Audio CD
pub fn is_sacd<R: Read + Seek>(reader: R) -> bool {
    Sectors::open(reader).is_ok()
}

impl<R: Read + Seek> Reader<R> {
    /// Opens an image, at the start of its first area
    pub fn open(reader: R) -> Result<Self> {
        let (mut sectors, place) = Sectors::open(reader)?;
        let master = sectors.get(place)?.to_vec();
        let charset = master[0x8a];
        let mut disc = Disc::default();
        if sectors.has(place + 1, b"SACDText")? {
            let texts = sectors.get(place + 1)?;
            let text = |at: usize| text(texts, number(texts, at, 2), charset);
            disc.album = text(0x10);
            disc.artist = text(0x12);
            disc.publisher = text(0x14);
            disc.copyright = text(0x16);
            disc.title = text(0x20);
        }
        let (year, month, day) = (number(&master, 0x78, 2) as u16, master[0x7a], master[0x7b]);
        disc.date = (year > 0).then_some((year, month, day));

        let mut areas = Vec::new();
        let mut error = Error::Invalid("a Super Audio CD without audio");
        // Each one has its index before its audio, and a copy after it
        for (places, name) in [([0x40, 0x44], b"TWOCHTOC"), ([0x48, 0x4c], b"MULCHTOC")] {
            for place in places.map(|at| number(&master, at, 4) as u64).into_iter().filter(|place| *place > 0) {
                match area(&mut sectors, place, name) {
                    Ok(area) => {
                        areas.push(area);
                        break;
                    }
                    Err(Error::Io(e)) => return Err(Error::Io(e)),
                    Err(e) => error = e,
                }
            }
        }
        let next = areas.first().ok_or(error)?.sectors.start;
        let (sector, packets) = (vec![0; SECTOR], Vec::new().into_iter());
        Ok(Self { sectors, disc, areas, current: 0, next, sector, packets, position: 0, frame: Vec::new() })
    }

    /// What the disc says of itself
    pub fn disc(&self) -> &Disc {
        &self.disc
    }

    /// Its areas: the one in stereo goes first, if there is one
    pub fn areas(&self) -> &[Area] {
        &self.areas
    }

    /// The one that is being read
    pub fn area(&self) -> &Area {
        &self.areas[self.current]
    }

    /// Goes to the start of another area
    ///
    /// # Panics
    ///
    /// If there is not such an area
    pub fn select(&mut self, area: usize) {
        self.go_to(self.areas[area].sectors.start);
        (self.current, self.position) = (area, 0);
    }

    /// The number of the frame that comes next. After an error, the one after what was lost
    pub fn position(&self) -> u64 {
        self.position
    }

    /// How many frames of the area are in the file: fewer than what it says if it is cut short
    pub fn frames_present(&mut self) -> Result<u64> {
        let Area { frames, sectors, .. } = self.area().clone();
        let present = self.sectors.count()?;
        if present >= sectors.end {
            return Ok(frames);
        }
        // The last one that starts is not whole
        for sector in (sectors.start..present).rev().take(LONGEST_GAP as usize) {
            if let Some(number) = self.starts(sector)?.into_iter().last() {
                return Ok(number.min(frames));
            }
        }
        Ok(0)
    }

    /// The next frame, or `None` at the end. After an error, the next call goes on with what follows
    pub fn next_frame(&mut self) -> Result<Option<Frame<'_>>> {
        let area = &self.areas[self.current];
        let (end, frames) = (area.sectors.end, area.frames);
        let whole = (area.coding == Coding::Dsd).then_some(area.channel_count * FRAME_BYTES);
        let mut found = None;
        self.frame.clear();
        loop {
            let Some(packet) = self.packets.as_slice().first().cloned() else {
                if self.next >= end {
                    break;
                }
                let sector = match self.sectors.get(self.next) {
                    Ok(sector) => sector,
                    // Cut short: the frame that was being read is not whole
                    Err(Error::Truncated) => {
                        (self.next, found) = (end, None);
                        break;
                    }
                    Err(error) => return Err(error),
                };
                self.sector.copy_from_slice(sector);
                self.next += 1;
                match packets(&self.sector) {
                    Some(packets) => self.packets = packets.into_iter(),
                    // Without a frame, the next one says how much was lost
                    None => {
                        if let Some(number) = found {
                            self.position = number + 1;
                            return Err(Error::Invalid("a damaged sector"));
                        }
                    }
                }
                continue;
            };
            if packet.is_audio {
                match packet.starts {
                    // It is of the next call
                    Some(_) if found.is_some() => break,
                    // The ones before the place of a jump are not wanted, and a damaged time can say anything
                    Some(number) if (self.position..frames).contains(&number) => found = Some(number),
                    _ => {}
                }
                if found.is_some() {
                    self.frame.extend_from_slice(&self.sector[packet.data]);
                }
            }
            self.packets.next();
            // It is known how long a plain one is, so what goes after it does not matter
            if whole.is_some_and(|whole| whole == self.frame.len()) {
                break;
            }
        }
        let Some(number) = found else { return Ok(None) };
        self.position = number + 1;
        if whole.is_some_and(|whole| whole != self.frame.len()) {
            return Err(Error::Invalid("a frame that is not whole"));
        }
        Ok(Some(Frame { number, data: &self.frame }))
    }

    /// Goes to a frame of the area: it will be the next one, or the first one after it if it is damaged
    pub fn seek(&mut self, frame: u64) -> Result<()> {
        let Area { frames, sectors, .. } = self.area().clone();
        self.position = frame.min(frames);
        // The frames have almost the same size everywhere, so it is close to where it would be if they had the same
        let (mut low, mut first) = (sectors.start, 0);
        let (mut high, mut last) = (sectors.end.min(self.sectors.count()?.max(low)), frames.max(1));
        for step in 0.. {
            let (wide, ahead) = (high.saturating_sub(low), self.position.saturating_sub(first));
            if wide <= 16 || ahead <= 4 {
                break;
            }
            // Something damaged could make it go there forever: after some steps, by halves
            let guess = if step < 8 { wide * ahead / last.saturating_sub(first).max(1) } else { wide / 2 };
            let from = low + guess.saturating_sub(4).clamp(1, wide - 1);
            match self.first_start(from, high)? {
                Some((sector, number)) if number <= self.position && number >= first => (low, first) = (sector, number),
                Some((_, number)) if number <= last => (high, last) = (from, number),
                _ => high = from,
            }
        }
        self.go_to(low);
        Ok(())
    }

    fn go_to(&mut self, sector: u64) {
        self.next = sector;
        self.packets = Vec::new().into_iter();
    }

    /// The first frame that starts in some sectors: where, and which one
    fn first_start(&mut self, from: u64, to: u64) -> Result<Option<(u64, u64)>> {
        for sector in from..to.min(from + LONGEST_GAP) {
            if let Some(number) = self.starts(sector)?.first() {
                return Ok(Some((sector, *number)));
            }
        }
        Ok(None)
    }

    /// The frames that start in a sector
    fn starts(&mut self, sector: u64) -> Result<Vec<u64>> {
        let packets = match self.sectors.get(sector) {
            Ok(sector) => packets(sector).unwrap_or_default(),
            Err(Error::Truncated) => Vec::new(),
            Err(error) => return Err(error),
        };
        Ok(packets.iter().filter(|p| p.is_audio).filter_map(|p| p.starts).collect())
    }
}

/// An integer with its high byte first
fn number(data: &[u8], at: usize, bytes: usize) -> usize {
    data[at..at + bytes].iter().fold(0, |n, b| n << 8 | *b as usize)
}

/// Minutes, seconds and frames
fn time(data: &[u8], at: usize) -> u64 {
    let [minutes, seconds, frames] = [data[at], data[at + 1], data[at + 2]].map(u64::from);
    (minutes * 60 + seconds) * FRAMES_PER_SECOND as u64 + frames
}

/// The text at a place, up to its zero. Without a place there is no text
fn text(data: &[u8], at: usize, charset: u8) -> Text {
    let bytes = data.get(at..).filter(|_| at > 0).and_then(|t| t.split(|b| *b == 0).next()).unwrap_or_default();
    Text { bytes: bytes.to_vec(), charset }
}

/// Reads the index of an area
fn area<R: Read + Seek>(sectors: &mut Sectors<R>, place: u64, name: &[u8; 8]) -> Result<Area> {
    if !sectors.has(place, name)? {
        return Err(Error::Invalid("the index of an area is missing"));
    }
    let index = sectors.get(place)?.to_vec();
    let (first, last) = (number(&index, 0x48, 4) as u64, number(&index, 0x4c, 4) as u64);
    let channel_count = index[0x20] as usize;
    if first == 0 || last < first || !(1..=6).contains(&channel_count) {
        return Err(Error::Invalid("the index of an area is damaged"));
    }
    let surround = Channels::STEREO | Channels::FRONT_CENTER | Channels::SIDE_LEFT | Channels::SIDE_RIGHT;
    let channels = match channel_count {
        2 => Channels::STEREO,
        5 => surround,
        6 => surround | Channels::LFE,
        _ => Channels::NONE,
    };
    let coding = match sectors.get(first).map(|sector| (packets(sector).is_some(), sector[0] & 1)) {
        Ok((true, compressed)) => [Coding::Dsd, Coding::Dst][compressed as usize],
        Err(Error::Io(error)) => return Err(Error::Io(error)),
        // The audio is damaged, or it is not there
        _ => [Coding::Dsd, Coding::Dst][(index[0x15] == 0) as usize],
    };

    let mut tracks = vec![Track::default(); index[0x45] as usize];
    let charset = index[0x5a];
    for sector in place + 1..place + (number(&index, 0x0a, 2) as u64).min(256) {
        let Ok(data) = sectors.get(sector) else { break };
        match &data[..8] {
            b"SACDTRL2" => {
                for (i, track) in tracks.iter_mut().enumerate() {
                    (track.start, track.frames) = (time(data, 8 + 4 * i), time(data, 1028 + 4 * i));
                }
            }
            b"SACD_IGL" => {
                for (track, code) in tracks.iter_mut().zip(data[8..].chunks_exact(12)) {
                    let right = code.iter().all(u8::is_ascii_alphanumeric);
                    track.isrc = right.then(|| code.iter().map(|b| *b as char).collect());
                }
            }
            b"SACDTTxt" => {
                // The texts of each track are at a place from here, which can be in another sector
                let places: Vec<usize> = (0..tracks.len()).map(|i| number(data, 8 + 2 * i, 2)).collect();
                for (track, at) in tracks.iter_mut().zip(places).filter(|(_, at)| *at > 0) {
                    let from = sector + (at / SECTOR) as u64;
                    let mut data = Vec::new();
                    for sector in from..from + 2 {
                        data.extend_from_slice(sectors.get(sector).unwrap_or_default());
                    }
                    names(track, data.get(at % SECTOR..).unwrap_or_default(), charset);
                }
            }
            _ => {}
        }
    }
    let frames = time(&index, 0x40);
    Ok(Area { channel_count, channels, coding, frames, tracks, sectors: first..last + 1 })
}

/// The texts of a track: how many there are, and each one with what it is, up to a multiple of 4
fn names(track: &mut Track, data: &[u8], charset: u8) {
    let mut at = 4;
    for _ in 0..data.first().copied().unwrap_or(0) {
        let Some(kind) = data.get(at) else { break };
        let found = text(data, at + 2, charset);
        let length = found.bytes.len();
        match kind {
            1 => track.title = found,
            2 => track.performer = found,
            _ => {}
        }
        at += (2 + length + 1).next_multiple_of(4);
    }
}

/// The packets of a sector with audio: their count, how many frames start in it, the length of each packet, and the time of
/// each one of those frames. `None` if it is damaged
fn packets(sector: &[u8]) -> Option<Vec<Packet>> {
    let (count, starts, compressed) = (sector[0] >> 5, sector[0] >> 2 & 7, sector[0] & 1);
    let mut at = 1 + 2 * count as usize;
    // With DST there is one byte more, with how many sectors the frame is in
    let mut times = sector[at..].chunks_exact(3 + compressed as usize).take(starts as usize);
    at += starts as usize * (3 + compressed as usize);
    let mut all = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let head = number(sector, 1 + 2 * i, 2);
        let starts = if head & 0x8000 != 0 { Some(time(times.next()?, 0)) } else { None };
        let data = at..at + (head & 0x7ff);
        at = data.end;
        // The others are filling, or something else that is not audio
        all.push(Packet { starts, is_audio: head >> 11 & 7 == 2, data });
    }
    (count > 0 && at <= SECTOR && times.next().is_none()).then_some(all)
}
