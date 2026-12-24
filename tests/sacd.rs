// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Images of discs that are made here, with the layout that was seen in two real ones. Their audio is not audio: each
//! frame has bytes that say which one it is

use std::io::Cursor;

use nepantla_codecs::sacd::{is_sacd, Coding, Reader, FRAME_BYTES};
use nepantla_codecs::{Channels, Error};

const SECTOR: usize = 2048;

fn put(sector: &mut [u8], at: usize, bytes: &[u8]) {
    sector[at..at + bytes.len()].copy_from_slice(bytes);
}

fn time(frame: usize) -> [u8; 3] {
    [frame / 4500, frame / 75 % 60, frame % 75].map(|x| x as u8)
}

/// Plain frames go three in each 14 sectors, with something that is not audio at the start of each one
fn plain(frames: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let audio = frames.concat();
    let size = frames[0].len();
    let mut sectors = Vec::new();
    for (i, piece) in audio.chunks(2016).enumerate() {
        let from = i * 2016;
        let start = from.next_multiple_of(size);
        let starts = start < from + piece.len();
        let mut packets = Vec::new();
        if start > from {
            packets.push((false, start.min(from + piece.len()) - from));
        }
        if starts {
            packets.push((true, from + piece.len() - start));
        }
        let head = 1 + 2 * (packets.len() + 1) + 3 * starts as usize;
        let mut sector = vec![((packets.len() + 1) as u8) << 5 | (starts as u8) << 2];
        sector.extend((3u16 << 11 | (32 - head) as u16).to_be_bytes());
        for (start, length) in packets {
            sector.extend(((start as u16) << 15 | 2 << 11 | length as u16).to_be_bytes());
        }
        if starts {
            sector.extend(time(start / size));
        }
        sector.resize(32, 0);
        sector.extend(piece);
        sector.resize(SECTOR, 0);
        sectors.push(sector);
    }
    sectors
}

/// Compressed frames go one after another, up to seven in a sector
fn compressed(frames: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let mut sectors = Vec::new();
    let (mut frame, mut at) = (0, 0);
    while frame < frames.len() {
        let (mut heads, mut times, mut data) = (Vec::new(), Vec::new(), Vec::new());
        while frame < frames.len() && heads.len() < 14 {
            let room = SECTOR - 1 - heads.len() - times.len() - data.len();
            let own = if at == 0 { 6 } else { 2 };
            if room <= own {
                break;
            }
            let piece = &frames[frame][at..frames[frame].len().min(at + room - own)];
            heads.extend((((at == 0) as u16) << 15 | 2 << 11 | piece.len() as u16).to_be_bytes());
            if at == 0 {
                times.extend(time(frame));
                times.push(8);
            }
            data.extend(piece);
            at += piece.len();
            if at == frames[frame].len() {
                (frame, at) = (frame + 1, 0);
            }
        }
        let mut sector = vec![((heads.len() / 2) as u8) << 5 | ((times.len() / 4) as u8) << 2 | 1];
        [heads, times, data].iter().for_each(|x| sector.extend(x));
        sector.resize(SECTOR, 0);
        sectors.push(sector);
    }
    sectors
}

struct Mix {
    channels: usize,
    coding: Coding,
    frames: Vec<Vec<u8>>,
    /// The start and the frames of each track
    tracks: Vec<(usize, usize)>,
}

fn mix(channels: usize, coding: Coding, count: usize) -> Mix {
    let mut random = 0x2545_f491u32;
    let frames = (0..count)
        .map(|i| {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let size = channels * FRAME_BYTES;
            let size = if coding == Coding::Dst { size / 3 + (random >> 20) as usize % (size / 9) } else { size };
            (0..size).map(|n| if n < 4 { (i >> (8 * n)) as u8 } else { (n * 7 + i) as u8 | 1 }).collect()
        })
        .collect();
    let tracks = vec![(0, count / 3), (count / 3, count / 3), (count / 3 * 2 + 5, count / 3 - 5)];
    Mix { channels, coding, frames, tracks }
}

/// Eight sectors with the index, the last three with the texts
fn index(mix: &Mix, first: usize, last: usize) -> Vec<Vec<u8>> {
    let mut all = vec![vec![0; SECTOR]; 8];
    put(&mut all[0], 0, if mix.channels == 2 { b"TWOCHTOC" } else { b"MULCHTOC" });
    all[0][0x0b] = 8;
    all[0][0x15] = if mix.coding == Coding::Dst { 0 } else { 2 };
    all[0][0x20] = mix.channels as u8;
    put(&mut all[0], 0x40, &time(mix.frames.len()));
    all[0][0x45] = mix.tracks.len() as u8;
    put(&mut all[0], 0x48, &(first as u32).to_be_bytes());
    put(&mut all[0], 0x4c, &(last as u32).to_be_bytes());
    put(&mut all[0], 0x58, b"en\x02");
    for (sector, name) in [(1, b"SACDTRL1"), (2, b"SACDTRL2"), (3, b"SACD_IGL"), (5, b"SACDTTxt")] {
        put(&mut all[sector], 0, name);
    }
    put(&mut all[3], 8, b"XXABC2600001");
    for (i, (start, count)) in mix.tracks.iter().enumerate() {
        put(&mut all[2], 8 + 4 * i, &time(*start));
        put(&mut all[2], 1028 + 4 * i, &time(*count));
    }
    // The first track has its name in two alphabets, the second one starts in a sector and ends in the next one, and the
    // third one has nothing
    let first = b"\x02\0\0\0\x01 Canci\xf3n\0\0\0\x02 Artist\0";
    let second = b"\x03\0\0\0\x01 Second track\0\0\x81 Phonetic\0\0\x02 Somebody\0";
    put(&mut all[5], 8, &[0x10, 0, 0x17, 0xf0]);
    put(&mut all[7], 0, first);
    let mut texts = all[7].clone();
    texts.resize(2 * SECTOR, 0);
    put(&mut texts, 0x7f0, second);
    all[7] = texts[..SECTOR].to_vec();
    all.push(texts[SECTOR..].to_vec());
    all[0][0x0b] = 9;
    all
}

/// The image of a disc, with sectors of 2048 bytes
fn disc(mixes: &[Mix]) -> Vec<u8> {
    let mut sectors = vec![vec![0; SECTOR]; 544];
    let mut master = vec![0; SECTOR];
    put(&mut master, 0, b"SACDMTOC");
    put(&mut master, 0x78, &[0x07, 0xd1, 5, 15]);
    put(&mut master, 0x88, b"en\x02");
    for mix in mixes {
        let audio = if mix.coding == Coding::Dst { compressed(&mix.frames) } else { plain(&mix.frames) };
        let (place, first) = (sectors.len(), sectors.len() + 9);
        let index = index(mix, first, first + audio.len() - 1);
        let at = if mix.channels == 2 { 0x40 } else { 0x48 };
        put(&mut master, at, &(place as u32).to_be_bytes());
        put(&mut master, at + 4, &((first + audio.len()) as u32).to_be_bytes());
        sectors.extend(index.iter().cloned());
        sectors.extend(audio);
        sectors.extend(index);
    }
    let mut texts = vec![0; SECTOR];
    put(&mut texts, 0, b"SACDText");
    put(&mut texts, 0x10, &[0, 0x40, 0, 0x46, 0, 0, 0, 0x50]);
    put(&mut texts, 0x20, &[0, 0x60]);
    put(&mut texts, 0x40, b"Album\0Somebody\0");
    put(&mut texts, 0x50, b"\xa9 2001\0");
    put(&mut texts, 0x60, b"Disc 1\0");
    for place in [510, 520, 530] {
        sectors[place].clone_from(&master);
        sectors[place + 1].clone_from(&texts);
    }
    sectors.concat()
}

/// The same with sectors of 2064 bytes
fn longer(image: &[u8]) -> Vec<u8> {
    image
        .chunks(SECTOR)
        .enumerate()
        .flat_map(|(i, s)| [&(i as u32).to_be_bytes(), &[9; 8][..], s, &[7; 4]].concat())
        .collect()
}

/// Everything in an area: which frames there are, and how many errors
fn read(reader: &mut Reader<Cursor<&[u8]>>, mix: &Mix) -> (Vec<u64>, usize) {
    let (mut numbers, mut errors) = (Vec::new(), 0);
    loop {
        match reader.next_frame() {
            Ok(Some(frame)) => {
                assert!(frame.data == mix.frames[frame.number as usize], "{}", frame.number);
                numbers.push(frame.number);
            }
            Ok(None) => return (numbers, errors),
            Err(_) => errors += 1,
        }
        assert!(numbers.len() + errors <= mix.frames.len());
    }
}

#[test]
fn it_reads_the_index_and_every_frame() {
    let mixes = [mix(2, Coding::Dsd, 100), mix(6, Coding::Dst, 90)];
    let image = disc(&mixes);
    for image in [image.clone(), longer(&image)] {
        assert!(is_sacd(Cursor::new(&image)));
        let mut reader = Reader::open(Cursor::new(&image[..])).unwrap();
        let info = reader.disc().clone();
        assert_eq!((info.album.to_string(), info.artist.to_string()), ("Album".into(), "Somebody".into()));
        assert_eq!((info.copyright.to_string(), info.title.to_string()), ("© 2001".into(), "Disc 1".into()));
        assert!(info.publisher.is_empty() && info.date == Some((2001, 5, 15)));

        let areas = reader.areas().to_vec();
        let surround =
            Channels::STEREO | Channels::FRONT_CENTER | Channels::LFE | Channels::SIDE_LEFT | Channels::SIDE_RIGHT;
        assert_eq!(areas.len(), 2);
        assert_eq!((areas[0].channels, areas[0].coding, areas[0].frames), (Channels::STEREO, Coding::Dsd, 100));
        assert_eq!((areas[1].channels, areas[1].coding, areas[1].frames), (surround, Coding::Dst, 90));
        let tracks = &areas[0].tracks;
        let texts: Vec<_> = tracks.iter().map(|t| (t.title.to_string(), t.performer.to_string())).collect();
        assert_eq!(texts[0], ("Canción".into(), "Artist".into()));
        assert_eq!(texts[1], ("Second track".into(), "Somebody".into()));
        assert_eq!(texts[2], Default::default());
        assert_eq!(tracks.iter().map(|t| (t.start, t.frames)).collect::<Vec<_>>(), [(0, 33), (33, 33), (71, 28)]);
        assert_eq!((tracks[0].isrc.as_deref(), &tracks[1].isrc), (Some("XXABC2600001"), &None));

        for (i, mix) in mixes.iter().enumerate() {
            reader.select(i);
            assert_eq!(reader.frames_present(), Ok(mix.frames.len() as u64));
            assert_eq!(read(&mut reader, mix), ((0..mix.frames.len() as u64).collect(), 0));
            assert_eq!(reader.position(), mix.frames.len() as u64);
        }
    }
}

#[test]
fn it_goes_to_any_frame() {
    for coding in [Coding::Dsd, Coding::Dst] {
        let mixes = [mix(2, coding, 2000)];
        let image = disc(&mixes);
        let mut reader = Reader::open(Cursor::new(&image[..])).unwrap();
        for frame in (0..2000).step_by(61).chain([1999, 3, 0, 1000, 999]) {
            reader.seek(frame).unwrap();
            assert_eq!(reader.position(), frame);
            for number in frame..(frame + 3).min(2000) {
                let got = reader.next_frame().unwrap().unwrap();
                assert!(got.number == number && got.data == mixes[0].frames[number as usize], "{coding:?} {number}");
            }
        }
        reader.seek(5000).unwrap();
        assert_eq!((reader.position(), reader.next_frame()), (2000, Ok(None)));
    }
}

/// Only what is damaged is lost, and the number of the next frame says how much
#[test]
fn it_goes_on_after_what_is_damaged() {
    for coding in [Coding::Dsd, Coding::Dst] {
        let mixes = [mix(2, coding, 600)];
        let image = disc(&mixes);
        let start = 553 * SECTOR;
        let mut damaged = image.clone();
        damaged[start + 700 * SECTOR..start + 703 * SECTOR].fill(0xff);
        let mut reader = Reader::open(Cursor::new(&damaged[..])).unwrap();
        let (numbers, _) = read(&mut reader, &mixes[0]);
        // Three sectors are in one plain frame, and in some of the others, which end where the next one starts
        let expected = if coding == Coding::Dsd { 599..600 } else { 594..599 };
        assert!(expected.contains(&numbers.len()), "{coding:?}: {}", numbers.len());
        assert!(numbers.windows(2).all(|w| w[0] < w[1]) && numbers.ends_with(&[598, 599]));
        reader.seek(500).unwrap();
        assert_eq!(reader.next_frame().unwrap().unwrap().number, 500);

        // The index of the disc and the one of the area have a copy
        let mut damaged = image.clone();
        damaged[510 * SECTOR..512 * SECTOR].fill(0);
        damaged[544 * SECTOR..545 * SECTOR].fill(0);
        let mut reader = Reader::open(Cursor::new(&damaged[..])).unwrap();
        assert_eq!(reader.areas()[0].tracks.len(), 3);
        assert_eq!(read(&mut reader, &mixes[0]).0.len(), 600);

        // Cut short
        let cut = &image[..start + 500 * SECTOR + 100];
        let mut reader = Reader::open(Cursor::new(cut)).unwrap();
        assert_eq!(reader.area().frames, 600);
        let present = reader.frames_present().unwrap();
        assert!(present > 100 && present < 599, "{present}");
        assert_eq!(read(&mut reader, &mixes[0]), ((0..present).collect(), 0));
        reader.seek(550).unwrap();
        assert_eq!(reader.next_frame(), Ok(None));
    }
}

#[test]
fn other_files_are_not_a_disc() {
    for data in [vec![], vec![0; 3_000_000], b"CD001".repeat(500_000)] {
        assert!(!is_sacd(Cursor::new(&data)));
        let error = Reader::open(Cursor::new(&data[..])).err();
        assert_eq!(error, Some(Error::Invalid("that is not the image of a Super Audio CD")));
    }
}

/// It never panics, and it always ends
#[test]
fn it_survives_any_data() {
    let mut random = 0x1234_5678u32;
    let mut next = move || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize
    };
    let mut opened = 0;
    for coding in [Coding::Dsd, Coding::Dst] {
        let image = disc(&[mix(2, coding, 60)]);
        for _ in 0..300 {
            let mut data = image.clone();
            for _ in 0..1 + next() % 30 {
                // Most of what decides how to read the rest is in the indexes and at the start of each sector
                let sector = if next() % 2 == 0 { 510 + next() % 45 } else { next() % (data.len() / SECTOR) };
                data[sector * SECTOR + next() % if next() % 3 == 0 { SECTOR } else { 0xa0 }] = next() as u8;
            }
            data.truncate(data.len() - next() % 2 * (next() % 200_000));
            let Ok(mut reader) = Reader::open(Cursor::new(&data[..])) else { continue };
            opened += 1;
            for area in 0..reader.areas().len() {
                reader.select(area);
                reader.frames_present().unwrap();
                for _ in 0..3 {
                    let (mut calls, mut last) = (0, reader.position());
                    while !matches!(reader.next_frame(), Ok(None)) {
                        calls += 1;
                        assert!(calls < 5000 && reader.position() > last);
                        last = reader.position();
                    }
                    reader.seek(next() as u64 % 100).unwrap();
                }
            }
        }
    }
    assert!(opened > 300, "{opened}");
}
