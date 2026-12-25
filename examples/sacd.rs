//! Checks that all of a Super Audio CD can be decoded, or saves a part of it as DSDIFF (`.dff`), which many players open:
//!
//! ```sh
//! cargo run --release --example sacd -- disc.iso
//! cargo run --release --example sacd -- disc.iso part.dff 60 30     # from second 60, 30 seconds
//! cargo run --release --example sacd -- disc.iso part.dff 60 30 1   # of the second area, if there is one
//! ```

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::time::Instant;

use nepantla_codecs::sacd::{Area, Coding, Reader, FRAMES_PER_SECOND, FRAME_BYTES, SAMPLE_RATE};
use nepantla_codecs::{dst, Error, Result};

type Failure = Box<dyn std::error::Error>;

/// How many frames are read before decoding them all at the same time
const BATCH: usize = 300;

fn main() -> std::result::Result<(), Failure> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (input, output) = match args[..] {
        [input] => (input, None),
        [input, output, ref rest @ ..] if rest.len() <= 3 => (input, Some((output, rest))),
        _ => return Err("usage: sacd DISC.iso [OUTPUT.dff [START_SECOND [SECONDS [AREA]]]]".into()),
    };
    let mut reader = Reader::open(File::open(input)?)?;
    for (i, area) in reader.areas().iter().enumerate() {
        let seconds = area.frames / FRAMES_PER_SECOND as u64;
        let (channels, coding, tracks) = (area.channel_count, area.coding, area.tracks.len());
        println!("area {i}: {channels} channels, {coding:?}, {tracks} tracks, {}:{:02}", seconds / 60, seconds % 60);
    }
    if let Some((output, rest)) = output {
        let number = |i: usize, usual: u64| rest.get(i).map_or(Ok(usual), |x| x.parse());
        let (start, seconds, area) = (number(0, 0)?, number(1, 30)?, number(2, 0)? as usize);
        if area >= reader.areas().len() {
            return Err("the disc does not have that area".into());
        }
        reader.select(area);
        let rate = FRAMES_PER_SECOND as u64;
        reader.seek(start.saturating_mul(rate))?;
        let mut file = Dsdiff::create(output, reader.area())?;
        let tally = decode(&mut reader, seconds.saturating_mul(rate), |audio| file.write(audio))?;
        file.finish()?;
        tally.print();
        println!("saved in {output}");
    } else {
        for area in 0..reader.areas().len() {
            println!("checking area {area}...");
            reader.select(area);
            decode(&mut reader, u64::MAX, |_| Ok(()))?.print();
        }
    }
    Ok(())
}

/// How many frames were right, and which ones were not
struct Tally {
    good: u64,
    /// For each error, how many times and the first frame that had it
    bad: BTreeMap<String, (u64, u64)>,
    speed: f64,
}

impl Tally {
    fn add_error(&mut self, error: Error, frame: u64) {
        self.bad.entry(error.to_string()).or_insert((0, frame)).0 += 1;
    }

    fn print(&self) {
        println!("  {} frames decoded, at {:.0} times real time with all the processors", self.good, self.speed);
        for (error, (count, first)) in &self.bad {
            println!("  {count} frames not decoded, the first one is the {first}: {error}");
        }
    }
}

/// Decodes up to `most` frames from where the reader is, and gives the DSD of each one in order. Silence for the bad ones
fn decode(
    reader: &mut Reader<File>,
    most: u64,
    mut each: impl FnMut(&[u8]) -> std::io::Result<()>,
) -> std::result::Result<Tally, Failure> {
    let (channels, coding) = (reader.area().channel_count, reader.area().coding);
    let mut tally = Tally { good: 0, bad: BTreeMap::new(), speed: 0.0 };
    let (begin, mut left, mut total) = (Instant::now(), most, 0u64);
    let threads = std::thread::available_parallelism().map_or(1, |x| x.get());
    loop {
        let mut batch: Vec<(u64, Result<Vec<u8>>)> = Vec::new();
        while left > 0 && batch.len() < BATCH {
            let position = reader.position();
            match reader.next_frame() {
                Ok(Some(frame)) => batch.push((frame.number, Ok(frame.data.to_vec()))),
                Ok(None) => left = 1,
                Err(Error::Io(kind)) => return Err(Error::Io(kind).into()),
                Err(error) => batch.push((position, Err(error))),
            }
            left -= 1;
        }
        if batch.is_empty() {
            break;
        }
        if coding == Coding::Dst {
            let size = batch.len().div_ceil(threads);
            std::thread::scope(|scope| {
                for part in batch.chunks_mut(size) {
                    scope.spawn(move || {
                        let mut decoder = dst::Decoder::new(channels, FRAME_BYTES);
                        for (_, data) in part {
                            if let Ok(frame) = data {
                                *data = decoder.decode(frame).map(<[u8]>::to_vec);
                            }
                        }
                    });
                }
            });
        }
        total += batch.len() as u64;
        for (number, data) in batch {
            match data {
                Ok(audio) => {
                    tally.good += 1;
                    each(&audio)?;
                }
                Err(error) => {
                    tally.add_error(error, number);
                    each(&vec![0x69; channels * FRAME_BYTES])?;
                }
            }
        }
        tally.speed = total as f64 / FRAMES_PER_SECOND as f64 / begin.elapsed().as_secs_f64();
        eprint!("\r  {total} frames");
    }
    eprintln!();
    Ok(tally)
}

/// A DSDIFF file, which is written with its lengths at zero and corrected at the end
struct Dsdiff {
    file: BufWriter<File>,
    header: u64,
    audio: u64,
}

impl Dsdiff {
    fn create(path: &str, area: &Area) -> std::result::Result<Self, Failure> {
        let names: &[u8] = match area.channel_count {
            2 => b"SLFTSRGT",
            5 => b"MLFTMRGTC   LS  RS  ",
            6 => b"MLFTMRGTC   LFE LS  RS  ",
            _ => return Err("only 2, 5 or 6 channels can be saved".into()),
        };
        let channels = [&(area.channel_count as u16).to_be_bytes(), names].concat();
        let properties = [
            b"SND ".to_vec(),
            chunk(b"FS  ", &SAMPLE_RATE.to_be_bytes()),
            chunk(b"CHNL", &channels),
            chunk(b"CMPR", b"DSD \x0enot compressed\0"),
        ];
        let mut header = [b"FRM8", &[0; 8][..], b"DSD "].concat();
        header.extend(chunk(b"FVER", &[1, 5, 0, 0]));
        header.extend(chunk(b"PROP", &properties.concat()));
        header.extend([b"DSD ", &[0; 8][..]].concat());
        // Never over a file that exists: it could be the disc
        let file = File::create_new(path).map_err(|error| format!("{path} could not be created: {error}"))?;
        let mut file = BufWriter::new(file);
        file.write_all(&header)?;
        Ok(Self { file, header: header.len() as u64, audio: 0 })
    }

    fn write(&mut self, audio: &[u8]) -> std::io::Result<()> {
        self.audio += audio.len() as u64;
        self.file.write_all(audio)
    }

    fn finish(mut self) -> std::io::Result<()> {
        for (at, length) in [(4, self.header - 12 + self.audio), (self.header - 8, self.audio)] {
            self.file.seek(SeekFrom::Start(at))?;
            self.file.write_all(&length.to_be_bytes())?;
        }
        self.file.flush()
    }
}

fn chunk(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
    assert!(data.len() % 2 == 0);
    [name, &(data.len() as u64).to_be_bytes()[..], data].concat()
}
