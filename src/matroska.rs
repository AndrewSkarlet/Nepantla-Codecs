// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The Matroska container (`.mka`, `.mkv`, `.webm`): its tracks and their packets.
//!
//! Written from RFC 9559 (Matroska) and RFC 8794 (EBML). It seeks to the exact packet, with an index or without it, and it
//! also reads files that are cut short, like a download that did not finish.
//!
//! ```no_run
//! use nepantla_codecs::matroska::Reader;
//!
//! let mut reader = Reader::open(std::fs::File::open("song.mka")?)?;
//! for track in reader.tracks() {
//!     println!("track {}: {}", track.number, track.codec);
//! }
//! while let Some(packet) = reader.next_packet()? {
//!     println!("{} bytes of the track {}", packet.data.len(), packet.track);
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use std::collections::VecDeque;
use std::io::{Read, Seek};

use crate::source::Source;
use crate::{Error, Result};

/// What a track has
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrackKind {
    /// Images
    Video,
    /// Sound
    Audio,
    /// Text or images over the video
    Subtitles,
    /// Something else
    #[default]
    Other,
}

/// How the sound of a track is
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Audio {
    /// Sample rate, in Hz
    pub sample_rate: f64,
    /// How many channels there are
    pub channels: u32,
    /// Bits of each sample, if it says so
    pub bits: Option<u32>,
}

/// A track of the file
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    /// Its number, which is in every packet
    pub number: u64,
    /// The one that the tags use for it
    uid: u64,
    /// What it has
    pub kind: TrackKind,
    /// How it is coded: `A_FLAC`, `A_OPUS`, `V_VP9`…
    pub codec: String,
    /// What the decoder needs before the first packet
    pub private: Vec<u8>,
    /// Its language, `eng` if it does not say it
    pub language: String,
    /// It is one of the ones to choose if nobody says otherwise
    pub default: bool,
    /// How long each frame is, in nanoseconds
    pub frame_duration: Option<u64>,
    /// How much the encoder added at the start, in nanoseconds. The times of the packets do not have it taken out
    pub delay: u64,
    /// Only if it has sound
    pub audio: Option<Audio>,
    /// The packets are compressed or encrypted, in a way that this does not undo
    pub encoded: bool,
    /// What was taken out of the start of every frame, and has to be put back
    stripped: Vec<u8>,
}

/// What a tag is about
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// All of the file
    File,
    /// A track, with its number
    Track(u64),
    /// A chapter, an edition or an attachment, or a track that is not there
    Other,
}

/// Something that the file says about itself
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    /// `ARTIST`, `TITLE`… as it is written
    pub name: String,
    /// What it says. The ones that are not text are left out
    pub value: String,
    /// At which level: 50 is the album and 30 the song. The standard says that it is 50 if the file does not say it, but the
    /// ones of ffmpeg do not say it and mix both, so here it is `None`
    pub level: Option<u64>,
    /// What it is about
    pub target: Target,
}

/// An image that goes with the file, like the cover
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    /// The name of its file, which for a cover is `cover.jpg` or similar. Empty if it was in a track
    pub name: String,
    /// What it is, if it says so
    pub description: String,
    /// `image/jpeg`, `image/png`…
    pub media_type: String,
    /// The file of the image
    pub data: Vec<u8>,
}

/// A frame of a track
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    /// The number of its track
    pub track: u64,
    /// When it starts, in the units of [`Reader::time_unit`]. The frames of a block that does not say how long they are
    /// have all the time of the first one
    pub time: i64,
    /// How long it is in those units, or 0 if it is not known
    pub duration: u64,
    /// How much of its end is not of the audio, in nanoseconds
    pub padding: u64,
    /// The data
    pub data: Vec<u8>,
}

/// One of the places of the index
struct Cue {
    time: u64,
    cluster: u64,
    inside: Option<u64>,
}

#[derive(Clone, Copy)]
struct Cluster {
    /// When it starts. It is not known until its first element
    time: Option<u64>,
    /// Where it ends, if it says it
    end: u64,
}

/// Reads a file
pub struct Reader<R> {
    source: Source<R>,
    time_unit: u64,
    duration: Option<f64>,
    title: Option<String>,
    tracks: Vec<Track>,
    cues: Vec<Cue>,
    /// Where the elements that are neither packets nor how to find them are, in order
    others: Vec<(u64, u64)>,
    /// How large what goes before the segment is
    head: u64,
    /// Where the segment starts, which is from where the places of the index are counted, and where it ends
    start: u64,
    end: u64,
    first_cluster: u64,
    /// The next element
    at: u64,
    cluster: Option<Cluster>,
    /// The file ends before what it says that it has
    cut: bool,
    /// The frames that were in the same block
    waiting: VecDeque<Packet>,
}

mod id {
    pub const EBML: u32 = 0x1a45_dfa3;
    pub const DOC_TYPE: u32 = 0x4282;
    pub const SEGMENT: u32 = 0x1853_8067;
    pub const SEEK_HEAD: u32 = 0x114d_9b74;
    pub const SEEK: u32 = 0x4dbb;
    pub const SEEK_ID: u32 = 0x53ab;
    pub const SEEK_POSITION: u32 = 0x53ac;
    pub const INFO: u32 = 0x1549_a966;
    pub const TIMESTAMP_SCALE: u32 = 0x2a_d7b1;
    pub const DURATION: u32 = 0x4489;
    pub const TITLE: u32 = 0x7ba9;
    pub const TRACKS: u32 = 0x1654_ae6b;
    pub const TRACK_ENTRY: u32 = 0xae;
    pub const TRACK_NUMBER: u32 = 0xd7;
    pub const TRACK_UID: u32 = 0x73c5;
    pub const TRACK_TYPE: u32 = 0x83;
    pub const FLAG_DEFAULT: u32 = 0x88;
    pub const DEFAULT_DURATION: u32 = 0x23_e383;
    pub const LANGUAGE: u32 = 0x22_b59c;
    pub const LANGUAGE_BCP47: u32 = 0x22_b59d;
    pub const CODEC_ID: u32 = 0x86;
    pub const CODEC_PRIVATE: u32 = 0x63a2;
    pub const CODEC_DELAY: u32 = 0x56aa;
    pub const AUDIO: u32 = 0xe1;
    pub const SAMPLING_FREQUENCY: u32 = 0xb5;
    pub const CHANNELS: u32 = 0x9f;
    pub const BIT_DEPTH: u32 = 0x6264;
    pub const CONTENT_ENCODINGS: u32 = 0x6d80;
    pub const CONTENT_ENCODING: u32 = 0x6240;
    pub const CONTENT_ENCODING_SCOPE: u32 = 0x5032;
    pub const CONTENT_ENCODING_TYPE: u32 = 0x5033;
    pub const CONTENT_COMPRESSION: u32 = 0x5034;
    pub const CONTENT_COMP_ALGO: u32 = 0x4254;
    pub const CONTENT_COMP_SETTINGS: u32 = 0x4255;
    pub const CUES: u32 = 0x1c53_bb6b;
    pub const CUE_POINT: u32 = 0xbb;
    pub const CUE_TIME: u32 = 0xb3;
    pub const CUE_TRACK_POSITIONS: u32 = 0xb7;
    pub const CUE_CLUSTER_POSITION: u32 = 0xf1;
    pub const CUE_RELATIVE_POSITION: u32 = 0xf0;
    pub const CLUSTER: u32 = 0x1f43_b675;
    pub const TIMESTAMP: u32 = 0xe7;
    pub const SIMPLE_BLOCK: u32 = 0xa3;
    pub const BLOCK_GROUP: u32 = 0xa0;
    pub const BLOCK: u32 = 0xa1;
    pub const BLOCK_DURATION: u32 = 0x9b;
    pub const DISCARD_PADDING: u32 = 0x75a2;
    pub const ATTACHMENTS: u32 = 0x1941_a469;
    pub const ATTACHED_FILE: u32 = 0x61a7;
    pub const FILE_DESCRIPTION: u32 = 0x467e;
    pub const FILE_NAME: u32 = 0x466e;
    pub const FILE_MEDIA_TYPE: u32 = 0x4660;
    pub const FILE_DATA: u32 = 0x465c;
    pub const CHAPTERS: u32 = 0x1043_a770;
    pub const TAGS: u32 = 0x1254_c367;
    pub const TAG: u32 = 0x7373;
    pub const TARGETS: u32 = 0x63c0;
    pub const TARGET_TYPE_VALUE: u32 = 0x68ca;
    pub const TAG_TRACK_UID: u32 = 0x63c5;
    pub const TAG_EDITION_UID: u32 = 0x63c9;
    pub const TAG_CHAPTER_UID: u32 = 0x63c4;
    pub const TAG_ATTACHMENT_UID: u32 = 0x63c6;
    pub const SIMPLE_TAG: u32 = 0x67c8;
    pub const TAG_NAME: u32 = 0x45a3;
    pub const TAG_STRING: u32 = 0x4487;
    pub const VOID: u32 = 0xec;
    pub const CRC_32: u32 = 0xbf;

    /// The ones that go in the segment, next to the clusters
    pub const TOP: [u32; 8] = [SEEK_HEAD, INFO, TRACKS, CUES, CLUSTER, ATTACHMENTS, CHAPTERS, TAGS];
}

/// How much damage is skipped when seeking, before giving up
const MOST_DAMAGE: usize = 1000;

/// How many packets are looked at to find an image that is in a track. It is the first one of the track, at the start
const MOST_BEFORE_IMAGE: usize = 1000;

/// The largest thing that is read whole, other than the frames: the index of a very long file
const LARGEST: u64 = 64 << 20;

/// Where an element is: its type, and where its data starts and ends
#[derive(Clone, Copy)]
struct Element {
    id: u32,
    start: u64,
    /// `None` until something that can not be inside of it, as in what is sent live
    end: Option<u64>,
}

/// A number whose first zeros say how many bytes it has. `marker`: with the bit after them, as the types have it. All its
/// bits as ones is that it is not known
fn variable(data: &[u8], marker: bool) -> Option<(Option<u64>, usize)> {
    let first = *data.first()?;
    let size = first.leading_zeros() as usize + 1;
    let bytes = data.get(..size).filter(|_| size <= 8)?;
    let value = bytes.iter().fold(0, |all, b| all << 8 | *b as u64);
    let mask = (1u64 << (7 * size)) - 1;
    Some((if marker { Some(value) } else { Some(value & mask).filter(|v| *v != mask) }, size))
}

/// The header of the element that is at the start of the data, and how many bytes it has
fn header(data: &[u8], at: u64) -> Option<Element> {
    let (id, id_size) = variable(data, true).filter(|(_, size)| *size <= 4)?;
    let (size, size_size) = variable(&data[id_size..], false)?;
    let start = at + (id_size + size_size) as u64;
    Some(Element { id: id? as u32, start, end: size.map(|size| start.saturating_add(size)) })
}

/// The elements inside of one that is already in memory. What is damaged ends it
fn inside(mut data: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    std::iter::from_fn(move || {
        let element = header(data, 0)?;
        let content = data.get(element.start as usize..element.end? as usize)?;
        data = &data[element.end? as usize..];
        Some((element.id, content))
    })
}

fn unsigned(data: &[u8]) -> u64 {
    data.iter().take(8).fold(0, |all, b| all << 8 | *b as u64)
}

fn signed(data: &[u8]) -> i64 {
    let bits = 8 * data.len().min(8) as u32;
    if bits == 0 {
        return 0;
    }
    (unsigned(data) << (64 - bits)) as i64 >> (64 - bits)
}

fn float(data: &[u8]) -> f64 {
    match data.len() {
        4 => f32::from_bits(unsigned(data) as u32) as f64,
        8 => f64::from_bits(unsigned(data)),
        _ => 0.0,
    }
}

fn text(data: &[u8]) -> String {
    let end = data.iter().position(|b| *b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

fn read_track(data: &[u8]) -> Track {
    let mut track = Track { language: "eng".into(), default: true, ..Track::default() };
    for (id, data) in inside(data) {
        match id {
            id::TRACK_NUMBER => track.number = unsigned(data),
            id::TRACK_UID => track.uid = unsigned(data),
            id::TRACK_TYPE => {
                track.kind = match unsigned(data) {
                    1 => TrackKind::Video,
                    2 => TrackKind::Audio,
                    0x11 => TrackKind::Subtitles,
                    _ => TrackKind::Other,
                }
            }
            id::FLAG_DEFAULT => track.default = unsigned(data) == 1,
            id::DEFAULT_DURATION => track.frame_duration = Some(unsigned(data)).filter(|d| *d > 0),
            id::LANGUAGE | id::LANGUAGE_BCP47 => track.language = text(data),
            id::CODEC_ID => track.codec = text(data),
            id::CODEC_PRIVATE => track.private = data.to_vec(),
            id::CODEC_DELAY => track.delay = unsigned(data),
            id::AUDIO => {
                let mut audio = Audio { sample_rate: 8000.0, channels: 1, bits: None };
                for (id, data) in inside(data) {
                    match id {
                        id::SAMPLING_FREQUENCY => audio.sample_rate = float(data),
                        id::CHANNELS => audio.channels = unsigned(data).clamp(1, 1 << 16) as u32,
                        id::BIT_DEPTH => audio.bits = u32::try_from(unsigned(data)).ok().filter(|b| *b > 0),
                        _ => {}
                    }
                }
                track.audio = Some(audio);
            }
            id::CONTENT_ENCODINGS => {
                let encodings: Vec<_> = inside(data).filter(|(id, _)| *id == id::CONTENT_ENCODING).collect();
                match &encodings[..] {
                    [] => {}
                    [(_, one)] => match stripped(one) {
                        Some(start) => track.stripped = start,
                        None => track.encoded = true,
                    },
                    _ => track.encoded = true,
                }
            }
            _ => {}
        }
    }
    track
}

/// The start that all the frames share and that is not in them, if that is all that was done to them
fn stripped(encoding: &[u8]) -> Option<Vec<u8>> {
    let (mut scope, mut kind, mut compression) = (1, 0, None);
    for (id, data) in inside(encoding) {
        match id {
            id::CONTENT_ENCODING_SCOPE => scope = unsigned(data),
            id::CONTENT_ENCODING_TYPE => kind = unsigned(data),
            id::CONTENT_COMPRESSION => compression = Some(data),
            _ => {}
        }
    }
    let find = |wanted: u32| inside(compression.unwrap_or(&[])).find(|(id, _)| *id == wanted).map(|(_, data)| data);
    // Algorithm 3. The scope is the frames, and not what goes in `CodecPrivate`
    (scope == 1 && kind == 0 && find(id::CONTENT_COMP_ALGO).is_some_and(|a| unsigned(a) == 3))
        .then(|| find(id::CONTENT_COMP_SETTINGS).unwrap_or(&[]).to_vec())
}

/// The tags of one `Tag`, all with the same target
fn read_tag(data: &[u8], tracks: &[Track], tags: &mut Vec<Tag>) {
    let (mut level, mut target) = (None, Target::File);
    for (id, data) in inside(data).filter(|(id, _)| *id == id::TARGETS).flat_map(|(_, targets)| inside(targets)) {
        match id {
            id::TARGET_TYPE_VALUE => level = Some(unsigned(data)),
            // 0 is all of them
            id::TAG_TRACK_UID | id::TAG_EDITION_UID | id::TAG_CHAPTER_UID | id::TAG_ATTACHMENT_UID
                if unsigned(data) != 0 =>
            {
                let track = tracks.iter().find(|t| id == id::TAG_TRACK_UID && t.uid == unsigned(data));
                target = track.map_or(Target::Other, |t| Target::Track(t.number));
            }
            _ => {}
        }
    }
    for (_, tag) in inside(data).filter(|(id, _)| *id == id::SIMPLE_TAG) {
        let find = |wanted: u32| inside(tag).find(|(id, _)| *id == wanted).map(|(_, data)| text(data));
        if let (Some(name), Some(value)) = (find(id::TAG_NAME), find(id::TAG_STRING)) {
            tags.push(Tag { name, value, level, target });
        }
    }
}

fn read_cues(data: &[u8]) -> Vec<Cue> {
    let points = inside(data).filter(|(id, _)| *id == id::CUE_POINT);
    let mut cues: Vec<Cue> = points
        .filter_map(|(_, point)| {
            let find = |data, wanted: u32| inside(data).find(move |(id, _)| *id == wanted).map(|(_, data)| data);
            let place = find(point, id::CUE_TRACK_POSITIONS)?;
            Some(Cue {
                time: unsigned(find(point, id::CUE_TIME)?),
                cluster: unsigned(find(place, id::CUE_CLUSTER_POSITION)?),
                inside: find(place, id::CUE_RELATIVE_POSITION).map(unsigned),
            })
        })
        .collect();
    cues.sort_by_key(|cue| cue.time);
    cues
}

impl<R: Read + Seek> Reader<R> {
    /// Opens a file
    pub fn open(reader: R) -> Result<Self> {
        let mut source = Source::new(reader);
        let length = source.length()?;
        let first = element(&mut source, 0)?.filter(|e| e.id == id::EBML);
        let not = Error::Invalid("that is not a Matroska file");
        let Some(Element { start, end: Some(end), .. }) = first else { return Err(not) };
        let kind = content(&mut source, start, end)?;
        let kind = inside(&kind).find(|(id, _)| *id == id::DOC_TYPE).map(|(_, data)| text(data));
        if !kind.is_some_and(|kind| kind == "matroska" || kind == "webm") {
            return Err(not);
        }
        let head = end;
        let segment = element(&mut source, head)?.filter(|e| e.id == id::SEGMENT).ok_or(Error::Truncated)?;
        // It can say that it is longer than what there is, if the file is cut short
        let end = segment.end.unwrap_or(length).min(length);
        let mut reader = Self {
            source,
            time_unit: 1_000_000,
            duration: None,
            title: None,
            tracks: Vec::new(),
            cues: Vec::new(),
            others: Vec::new(),
            head,
            start: segment.start,
            end,
            first_cluster: end,
            at: segment.start,
            cluster: None,
            cut: segment.end.is_some_and(|end| end > length),
            waiting: VecDeque::new(),
        };
        reader.read_top()?;
        if reader.tracks.is_empty() {
            return Err(Error::Invalid("a Matroska file without tracks"));
        }
        Ok(reader)
    }

    /// Everything before the first cluster, and what the file says that is after them
    fn read_top(&mut self) -> Result<()> {
        let (mut at, mut others) = (self.start, Vec::new());
        while let Some(e) = self.element(at)? {
            if e.id == id::CLUSTER {
                self.first_cluster = at;
                break;
            }
            let Some(end) = e.end else { break };
            if e.id == id::SEEK_HEAD {
                let list = content(&mut self.source, e.start, end)?;
                for (_, seek) in inside(&list).filter(|(id, _)| *id == id::SEEK) {
                    let find = |wanted: u32| inside(seek).find(|(id, _)| *id == wanted).map(|(_, data)| unsigned(data));
                    if let (Some(id), Some(position)) = (find(id::SEEK_ID), find(id::SEEK_POSITION)) {
                        others.push((id, self.start.saturating_add(position)));
                    }
                }
            }
            self.read_element(at, e, end)?;
            at = end;
        }
        for (id, place) in others.into_iter().filter(|(_, place)| *place >= at) {
            // What is not there, because the file is cut or because it is wrong, is as if it said nothing
            if let Some(e @ Element { end: Some(end), .. }) = self.element(place)?.filter(|e| e.id as u64 == id) {
                self.read_element(place, e, end)?;
            }
        }
        (self.at, self.cluster) = (self.first_cluster, None);
        Ok(())
    }

    fn read_element(&mut self, at: u64, e: Element, end: u64) -> Result<()> {
        if end > self.end {
            return Ok(());
        }
        if [id::INFO, id::TRACKS, id::ATTACHMENTS, id::CHAPTERS, id::TAGS].contains(&e.id)
            && !self.others.contains(&(at, end))
        {
            self.others.push((at, end));
        }
        if ![id::INFO, id::TRACKS, id::CUES].contains(&e.id) {
            return Ok(());
        }
        let data = content(&mut self.source, e.start, end)?;
        match e.id {
            id::INFO => {
                for (id, data) in inside(&data) {
                    match id {
                        id::TIMESTAMP_SCALE => self.time_unit = unsigned(data).max(1),
                        id::TITLE => self.title = Some(text(data)).filter(|t| !t.is_empty()),
                        id::DURATION => self.duration = Some(float(data)).filter(|d| d.is_finite() && *d > 0.0),
                        _ => {}
                    }
                }
            }
            id::TRACKS => {
                let entries = inside(&data).filter(|(id, _)| *id == id::TRACK_ENTRY);
                self.tracks = entries.map(|(_, data)| read_track(data)).collect();
            }
            _ => self.cues = read_cues(&data),
        }
        Ok(())
    }

    /// The element of a place, if it is inside of the segment
    fn element(&mut self, at: u64) -> Result<Option<Element>> {
        if at >= self.end {
            return Ok(None);
        }
        element(&mut self.source, at)
    }

    /// The tracks
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// The unit of all the times, in nanoseconds. It is often a million: a millisecond
    pub fn time_unit(&self) -> u64 {
        self.time_unit
    }

    /// How long the file says it is, in those units
    pub fn duration(&self) -> Option<f64> {
        self.duration
    }

    /// The title of the file, which is not in the tags
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The tags, in the order of the file
    pub fn tags(&mut self) -> Result<Vec<Tag>> {
        let mut tags = Vec::new();
        for data in self.contents(id::TAGS)? {
            for (_, tag) in inside(&data).filter(|(id, _)| *id == id::TAG) {
                read_tag(tag, &self.tracks, &mut tags);
            }
        }
        Ok(tags)
    }

    /// The images that are attached to the file. If there are none, the one of a track that has only an image, which is how
    /// ffmpeg copies a cover. What comes next does not change
    pub fn pictures(&mut self) -> Result<Vec<Picture>> {
        let mut pictures = Vec::new();
        for data in self.contents(id::ATTACHMENTS)? {
            for (_, file) in inside(&data).filter(|(id, _)| *id == id::ATTACHED_FILE) {
                let find = |wanted: u32| inside(file).find(|(id, _)| *id == wanted).map_or(&[][..], |(_, data)| data);
                let (media_type, data) = (text(find(id::FILE_MEDIA_TYPE)), find(id::FILE_DATA));
                if media_type.starts_with("image/") && !data.is_empty() {
                    let (name, description) = (text(find(id::FILE_NAME)), text(find(id::FILE_DESCRIPTION)));
                    pictures.push(Picture { name, description, media_type, data: data.to_vec() });
                }
            }
        }
        if pictures.is_empty() {
            let before = (self.at, self.cluster, self.cut, std::mem::take(&mut self.waiting));
            (self.at, self.cluster) = (self.first_cluster, None);
            let found = self.picture_in_a_track();
            (self.at, self.cluster, self.cut, self.waiting) = before;
            pictures.extend(found?);
        }
        Ok(pictures)
    }

    fn picture_in_a_track(&mut self) -> Result<Option<Picture>> {
        // The second one is how ffmpeg writes what does not have a name in Matroska, like PNG
        let can_be = |t: &&Track| {
            t.kind == TrackKind::Video && !t.encoded && ["V_MJPEG", "V_MS/VFW/FOURCC"].contains(&&t.codec[..])
        };
        let mut tracks: Vec<u64> = self.tracks.iter().filter(can_be).map(|t| t.number).collect();
        for _ in 0..MOST_BEFORE_IMAGE {
            if tracks.is_empty() {
                break;
            }
            let packet = match self.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(e @ Error::Io(_)) => return Err(e),
                Err(_) => continue,
            };
            let Some(i) = tracks.iter().position(|t| *t == packet.track) else { continue };
            tracks.remove(i);
            let media_type = match &packet.data[..] {
                [0xff, 0xd8, 0xff, ..] => "image/jpeg",
                [0x89, b'P', b'N', b'G', ..] => "image/png",
                _ => continue,
            };
            let (name, description) = (String::new(), String::new());
            return Ok(Some(Picture { name, description, media_type: media_type.into(), data: packet.data }));
        }
        Ok(None)
    }

    /// What is in each one of the elements of a type, of the ones next to the packets. The ones that are too large are left out
    fn contents(&mut self, wanted: u32) -> Result<Vec<Vec<u8>>> {
        let mut all = Vec::new();
        for (at, end) in self.others.clone() {
            if let Some(e) = self.element(at)?.filter(|e| e.id == wanted && end - e.start <= LARGEST) {
                all.push(content(&mut self.source, e.start, end)?);
            }
        }
        Ok(all)
    }

    /// The same file without its packets, which is small: it only has what goes next to them, like the tags, the chapters and
    /// the images. It is for getting with another library what this one does not read, like the chapters. It is a whole file
    /// even if this one is cut short, with what is left of it
    pub fn without_packets(&mut self) -> Result<Vec<u8>> {
        let mut file = content(&mut self.source, 0, self.head)?;
        // Without saying how large it is
        file.extend(id::SEGMENT.to_be_bytes());
        file.extend([1, 255, 255, 255, 255, 255, 255, 255]);
        for (start, end) in self.others.clone() {
            // The images can be anything, even very large
            if end - start <= LARGEST {
                file.extend(content(&mut self.source, start, end)?);
            }
        }
        // An empty cluster at the time 0: some look for the first one
        file.extend(id::CLUSTER.to_be_bytes());
        file.extend([0x83, id::TIMESTAMP as u8, 0x81, 0]);
        Ok(file)
    }

    /// Whether the file is cut short. If it was written live it does not say how large it is, so this is only known for sure
    /// after its last packet
    pub fn is_cut(&self) -> bool {
        self.cut
    }

    /// The next packet of any of the tracks, or `None` at the end. After an error, the next call goes on with what follows:
    /// if it can not be known where that is, with the next cluster
    pub fn next_packet(&mut self) -> Result<Option<Packet>> {
        while self.waiting.is_empty() {
            if !self.step()? {
                return Ok(None);
            }
        }
        Ok(self.waiting.pop_front())
    }

    /// Whether an element can be where the next one has to be
    fn belongs_here(&self, e: Element) -> bool {
        // Only a segment or a cluster can go without its size
        let whole = e.end.is_some() || e.id == id::CLUSTER;
        let filling = [id::VOID, id::CRC_32].contains(&e.id);
        whole
            && match self.cluster {
                Some(c) if c.end != u64::MAX => e.end.is_some_and(|end| end <= c.end),
                Some(_) => true,
                None => id::TOP.contains(&e.id) || filling,
            }
    }

    fn find_cluster(&mut self, mut at: u64) -> Result<u64> {
        while at < self.end {
            let data = self.source.bytes(at, 32 * 1024)?;
            match data.windows(4).position(|w| w == id::CLUSTER.to_be_bytes()) {
                Some(place) => return Ok((at + place as u64).min(self.end)),
                None => at += data.len().saturating_sub(3).max(1) as u64,
            }
        }
        Ok(self.end)
    }

    /// Goes through an element. `false` at the end
    fn step(&mut self) -> Result<bool> {
        if self.cluster.is_some_and(|c| self.at >= c.end) {
            self.cluster = None;
        }
        let e = match self.element(self.at) {
            Ok(None) => {
                // With only a part of a header
                self.cut |= self.at < self.end;
                return Ok(false);
            }
            Ok(Some(e)) if self.belongs_here(e) => e,
            Ok(_) | Err(Error::Invalid(_)) => {
                (self.at, self.cluster) = (self.find_cluster(self.at + 1)?, None);
                return Err(Error::Invalid("an element of Matroska"));
            }
            Err(e) => return Err(e),
        };
        if e.id == id::CLUSTER {
            self.at = e.start;
            self.cluster = Some(Cluster { time: None, end: cluster_end(e).unwrap_or(u64::MAX) });
            return Ok(true);
        }
        if id::TOP.contains(&e.id) {
            self.cluster = None;
        }
        let Some(end) = e.end else { return Ok(false) };
        self.at = end;
        if end > self.end {
            // The rest of it is not there
            self.cut = true;
            return Ok(false);
        }
        let Some(cluster) = &mut self.cluster else { return Ok(true) };
        match (e.id, cluster.time) {
            (id::TIMESTAMP, _) => {
                cluster.time = Some(unsigned(self.source.bytes(e.start, (end - e.start).min(8) as usize)?))
            }
            (id::SIMPLE_BLOCK, Some(time)) => {
                let block = content(&mut self.source, e.start, end)?;
                self.block(&block, time, None, 0)?;
            }
            (id::BLOCK_GROUP, Some(time)) => {
                let group = content(&mut self.source, e.start, end)?;
                let (mut block, mut duration, mut padding) = (None, None, 0);
                for (id, data) in inside(&group) {
                    match id {
                        id::BLOCK => block = Some(data),
                        id::BLOCK_DURATION => duration = Some(unsigned(data)),
                        // If it is negative, it is of the start
                        id::DISCARD_PADDING => padding = signed(data).max(0) as u64,
                        _ => {}
                    }
                }
                self.block(
                    block.ok_or(Error::Invalid("a group of Matroska without its block"))?,
                    time,
                    duration,
                    padding,
                )?;
            }
            _ => {}
        }
        Ok(true)
    }

    /// The frames of a block
    fn block(&mut self, block: &[u8], cluster: u64, duration: Option<u64>, padding: u64) -> Result<()> {
        let damaged = Error::Invalid("a block of Matroska");
        let (track, size) = variable(block, false).ok_or(damaged.clone())?;
        let track = track.and_then(|n| self.tracks.iter().find(|t| t.number == n)).ok_or(damaged.clone())?;
        let [high, low, flags, rest @ ..] = &block[size..] else { return Err(damaged) };
        let time = (cluster as i64).wrapping_add(i16::from_be_bytes([*high, *low]) as i64);
        let frames = laces(rest, flags >> 1 & 3).ok_or(damaged)?;

        let count = frames.len() as u64;
        let whole =
            duration.or_else(|| Some(track.frame_duration?.saturating_mul(count) / self.time_unit)).unwrap_or(0);
        let part = |i: u64| (whole as u128 * i as u128 / count as u128) as u64;
        for (i, frame) in (0..count).zip(frames) {
            self.waiting.push_back(Packet {
                track: track.number,
                time: time.wrapping_add(part(i) as i64),
                duration: part(i + 1) - part(i),
                padding: if i + 1 == count { padding } else { 0 },
                data: [&track.stripped[..], frame].concat(),
            });
        }
        Ok(())
    }

    /// Goes to the packet of a track that is being heard at a time: the last one that starts before it, or then. Gives when
    /// it starts, or `None` if that time is after the end
    pub fn seek(&mut self, track: u64, time: i64) -> Result<Option<i64>> {
        self.waiting.clear();
        let wanted = time.max(0) as u64;
        let cue = self.cues.partition_point(|cue| cue.time <= wanted).checked_sub(1);
        // A cue can point to the next packet of another track, so with two of them it is always before
        let places = [cue, cue.and_then(|i| i.checked_sub(1))].into_iter().flatten().collect::<Vec<_>>();
        for i in places {
            if self.go_to_cue(i)? {
                if let Some(found) = self.walk_to(track, time)? {
                    if found <= time {
                        return Ok(Some(found));
                    }
                }
            }
        }
        // In the cluster of that time the first packet of the track can be a later one: then it is in one of those before it
        let [last, before] = self.clusters_until(wanted)?;
        let mut found = None;
        for place in [last, before, self.first_cluster] {
            self.waiting.clear();
            (self.at, self.cluster) = (place, None);
            found = self.walk_to(track, time)?;
            if place == self.first_cluster || found.is_some_and(|found| found <= time) {
                break;
            }
        }
        Ok(found)
    }

    /// `false` if there is no cluster there
    fn go_to_cue(&mut self, i: usize) -> Result<bool> {
        let (place, inside) = (self.start.saturating_add(self.cues[i].cluster), self.cues[i].inside);
        let Some(cluster) = self.element(place)?.filter(|e| e.id == id::CLUSTER) else { return Ok(false) };
        self.waiting.clear();
        (self.at, self.cluster) = (place, None);
        // Up to its time, which goes before the blocks
        while self.cluster.map_or(true, |c| c.time.is_none()) {
            match self.step() {
                Ok(true) => {}
                // It is damaged: it can be found without the index
                Ok(false) | Err(Error::Invalid(_)) => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        self.waiting.clear();
        if let Some(place) = inside.and_then(|inside| cluster.start.checked_add(inside)).filter(|p| *p >= self.at) {
            let block = self.element(place)?.is_some_and(|e| [id::SIMPLE_BLOCK, id::BLOCK_GROUP].contains(&e.id));
            if block && cluster.end.map_or(true, |end| place < end) {
                self.at = place;
            }
        }
        Ok(true)
    }

    /// Without an index: goes from one cluster to the next one, looking only at their times. Gives the last one that starts
    /// before a time, or then, and the one before it
    fn clusters_until(&mut self, wanted: u64) -> Result<[u64; 2]> {
        let (mut at, mut best) = (self.first_cluster, [self.first_cluster; 2]);
        let mut cluster: Option<(u64, Option<u64>)> = None;
        let mut damage = 0;
        loop {
            let e = match self.element(at) {
                Ok(None) => break,
                Ok(Some(e)) => e,
                Err(Error::Invalid(_)) if damage < MOST_DAMAGE => {
                    (at, cluster) = (self.find_cluster(at + 1)?, None);
                    damage += 1;
                    continue;
                }
                Err(e) => return Err(e),
            };
            if e.id == id::CLUSTER {
                (cluster, at) = (Some((at, cluster_end(e))), e.start);
                continue;
            }
            match (e.id, cluster) {
                (id::TIMESTAMP, Some((place, end))) => {
                    let size = e.end.map_or(0, |end| end - e.start).min(8) as usize;
                    if unsigned(self.source.bytes(e.start, size)?) > wanted {
                        break;
                    }
                    best = [place, best[0]];
                    // A damaged one can say that it ends before its own time: that would go back forever
                    if let Some(end) = end.filter(|end| *end > e.start) {
                        at = end;
                        continue;
                    }
                }
                _ if e.end.is_none() => break,
                _ => {}
            }
            at = e.end.unwrap_or(u64::MAX);
        }
        Ok(best)
    }

    /// From here on, the packet that is heard at a time. What is damaged in the middle is skipped
    fn walk_to(&mut self, track: u64, time: i64) -> Result<Option<i64>> {
        // The frames of the last block that can have it
        let mut before: VecDeque<Packet> = VecDeque::new();
        let mut damage = 0;
        loop {
            let next = match self.next_packet() {
                Ok(next) => next,
                Err(e @ Error::Io(_)) => return Err(e),
                Err(e) => {
                    damage += 1;
                    if damage > MOST_DAMAGE {
                        return Err(e);
                    }
                    continue;
                }
            };
            let Some(packet) = next else {
                // The last one lasts until the end, which can be rounded
                let past = self.duration.is_some_and(|end| time as f64 > end);
                let found = before.front().filter(|_| !past).map(|p| p.time);
                self.waiting = before;
                return Ok(found);
            };
            if packet.track != track {
                continue;
            }
            if packet.time > time {
                let found = before.front().map_or(packet.time, |p| p.time);
                self.waiting.push_front(packet);
                while let Some(packet) = before.pop_back() {
                    self.waiting.push_front(packet);
                }
                return Ok(Some(found));
            }
            if before.front().is_some_and(|p| p.time != packet.time) {
                before.clear();
            }
            before.push_back(packet);
        }
    }

    /// Gives back what it was reading from
    pub fn into_inner(self) -> R {
        self.source.into_inner()
    }
}

/// Where a cluster ends, if it says it. All of them have their time inside, so one with nothing is damaged: it ends where
/// something that is not of it starts
fn cluster_end(cluster: Element) -> Option<u64> {
    cluster.end.filter(|end| *end > cluster.start)
}

fn element<R: Read + Seek>(source: &mut Source<R>, at: u64) -> Result<Option<Element>> {
    let data = source.bytes(at, 12)?;
    // With a part of its header, the file ends there
    match header(data, at) {
        None if data.len() == 12 => Err(Error::Invalid("an element of Matroska")),
        found => Ok(found),
    }
}

fn content<R: Read + Seek>(source: &mut Source<R>, start: u64, end: u64) -> Result<Vec<u8>> {
    let size = end - start;
    if size > LARGEST {
        return Err(Error::Unsupported("an element of Matroska that is too large"));
    }
    let data = source.bytes(start, size as usize)?;
    if (data.len() as u64) < size {
        return Err(Error::Truncated);
    }
    Ok(data.to_vec())
}

/// The frames of a block: only one, or their sizes before them, in one of three ways (RFC 9559, 10.3)
fn laces(data: &[u8], lacing: u8) -> Option<Vec<&[u8]>> {
    if lacing == 0 {
        return Some(vec![data]);
    }
    let (count, mut data) = data.split_first()?;
    let count = *count as usize;
    let mut sizes = Vec::with_capacity(count + 1);
    match lacing {
        // As in Ogg: each byte is added until one that is not 255
        1 => {
            for _ in 0..count {
                let end = data.iter().position(|b| *b != 255)?;
                sizes.push(255 * end + data[end] as usize);
                data = &data[end + 1..];
            }
        }
        // Each one is the difference with the last one, except for the first one
        3 => {
            let mut last = 0i64;
            for i in 0..count {
                let (value, size) = variable(data, false)?;
                let half = if i == 0 { 0 } else { (1i64 << (7 * size - 1)) - 1 };
                last = last.checked_add(value? as i64 - half).filter(|size| *size >= 0)?;
                sizes.push(last as usize);
                data = &data[size..];
            }
        }
        // All of them are the same
        _ => {
            let size = data.len() / (count + 1);
            if data.len() % (count + 1) != 0 {
                return None;
            }
            sizes.resize(count, size);
        }
    }
    let mut frames = Vec::with_capacity(count + 1);
    for size in sizes {
        let (frame, rest) = data.split_at_checked(size)?;
        frames.push(frame);
        data = rest;
    }
    frames.push(data);
    Some(frames)
}
