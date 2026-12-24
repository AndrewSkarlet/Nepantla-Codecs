// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The core of DTS with the files of `tests/dts`, which are tones and noise made for this (see its README). What they
//! do not have is in `src/dts/tests.rs`

use std::io::Cursor;

use nepantla_codecs::dts::{is_dts, Decoder, FrameHeader, Frames, Packing, Reader};
use nepantla_codecs::{Channels, Error};

fn file(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/dts/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn decode(data: &[u8]) -> (Vec<f32>, Channels) {
    let (mut decoder, mut all, mut channels) = (Decoder::new(), Vec::new(), Channels::NONE);
    for frame in Frames::new(data) {
        let audio = decoder.decode(frame).unwrap();
        assert_eq!(audio.lossless_bits(), None);
        all.extend_from_slice(audio.samples());
        channels = audio.channels();
    }
    (all, channels)
}

/// The same samples as another decoder, up to the rounding to 16 bits
#[test]
fn it_gives_the_same_as_another_decoder() {
    use Channels as C;
    let surround = C::STEREO | C::FRONT_CENTER | C::LFE | C::SIDE_LEFT | C::SIDE_RIGHT;
    let files = [
        ("51_754", 48_000, surround),
        ("stereo_44100", 44_100, C::STEREO),
        ("mono_256", 48_000, C::FRONT_CENTER),
        // Most files made by DTS itself have prediction
        ("prediction", 48_000, C::STEREO),
    ];
    for (name, rate, channels) in files {
        let data = file(&format!("{name}.dts"));
        let h = FrameHeader::parse(&data).unwrap();
        assert_eq!((h.sample_rate, h.channels, h.frames, h.dual_mono), (rate, channels, 512, false), "{name}");
        assert_eq!(data.len() % h.frame_size, 0, "{name}");

        let (samples, got) = decode(&data);
        assert_eq!(got, channels, "{name}");
        let expected = file(&format!("{name}.s16"));
        assert_eq!(samples.len(), expected.len() / 2, "{name}");
        for (i, (x, e)) in samples.iter().zip(expected.chunks_exact(2)).enumerate() {
            let e = i16::from_le_bytes([e[0], e[1]]) as f32;
            assert!((x * 32768.0 - e).abs() < 1.0, "{name}: sample {i} is {} and not {e}", x * 32768.0);
        }
    }
}

fn four_ways(data: &[u8]) -> [(Packing, Vec<u8>); 4] {
    let bits: Vec<u8> = data.iter().flat_map(|b| (0..8).rev().map(move |i| b >> i & 1)).collect();
    let words14: Vec<u8> = bits
        .chunks(14)
        .flat_map(|bits| {
            let word = (0..14).fold(0u16, |word, i| word << 1 | *bits.get(i).unwrap_or(&0) as u16);
            // The two bits on top are the sign
            (word | if word & 0x2000 != 0 { 0xc000 } else { 0 }).to_be_bytes()
        })
        .collect();
    let swapped = |data: &[u8]| -> Vec<u8> { data.chunks_exact(2).flat_map(|w| [w[1], w[0]]).collect() };
    [
        (Packing::Words, data.to_vec()),
        (Packing::SwappedWords, swapped(data)),
        (Packing::Words14, words14.clone()),
        (Packing::SwappedWords14, swapped(&words14)),
    ]
}

/// In a WAV or a CD the 16-bit words are the other way round, or have only 14 bits so that it is not so loud when
/// something plays it as if it were PCM
#[test]
fn it_reads_the_four_ways_to_write_it() {
    let data = file("stereo_44100.dts");
    let ways = four_ways(&data);
    let expected = decode(&data);
    for (packing, written) in ways {
        assert_eq!(Packing::detect(&written), Some(packing));
        assert_eq!(decode(&packing.unpack(&written)), expected, "{packing:?}");
    }
    assert_eq!(Packing::detect(&[0; 100]), None);
    assert_eq!(Packing::detect(&data[..5]), None);
}

/// The filter needs some of what goes before, so the first frame after a seek is not the same
#[test]
fn it_gives_the_same_after_a_seek() {
    let data = file("51_754.dts");
    let frames: Vec<&[u8]> = Frames::new(&data).collect();
    let (all, _) = decode(&data);
    let size = 512 * 6;
    let mut decoder = Decoder::new();
    decoder.decode(frames[0]).unwrap();
    decoder.reset();
    decoder.decode(frames[4]).unwrap();
    assert_eq!(decoder.decode(frames[5]).unwrap().samples(), &all[5 * size..6 * size]);
}

#[test]
fn it_finds_the_frames_among_other_things() {
    let data = file("mono_256.dts");
    let frames: Vec<&[u8]> = Frames::new(&data).collect();
    assert_eq!((frames.len(), frames.concat()), (10, data.clone()));

    // Rubbish in front with something that looks like a header, and half a frame at the end
    let mut other = vec![0x7f, 0xfe, 0x80, 0x01, 1, 2, 3];
    other.extend([7; 1000]);
    other.extend(&data);
    other.extend(&data[..200]);
    assert_eq!(Frames::new(&other).collect::<Vec<_>>(), frames);
}

#[test]
fn a_damaged_frame_is_an_error_and_the_next_one_goes_on() {
    let data = file("stereo_44100.dts");
    let frames: Vec<&[u8]> = Frames::new(&data).collect();
    let (all, _) = decode(&data);
    let mut decoder = Decoder::new();
    assert_eq!(decoder.decode(frames[0]).unwrap().samples(), &all[..1024]);
    let cut = &frames[1][..frames[1].len() / 2];
    assert_eq!(decoder.decode(cut).err(), Some(Error::Truncated));
    decoder.decode(frames[2]).unwrap();
    assert_eq!(decoder.decode(frames[3]).unwrap().samples(), &all[3 * 1024..4 * 1024]);
    assert_eq!(decoder.decode(&[]).err(), Some(Error::Truncated));
    assert_eq!(decoder.decode(&[0; 100]).err(), Some(Error::Invalid("no sync word")));
}

/// Whatever the data is, there is an error or some audio: it never panics nor makes up more samples
#[test]
fn it_survives_any_data() {
    let mut random = 0x1234_5678u32;
    let mut next = move || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize
    };
    let mut decoder = Decoder::new();
    let (mut good, mut bad) = (0, 0);
    for name in ["51_754.dts", "stereo_44100.dts", "mono_256.dts", "prediction.dts"] {
        let data = file(name);
        let frames: Vec<&[u8]> = Frames::new(&data).collect();
        for round in 0..1500 {
            let mut frame = frames[round % frames.len()].to_vec();
            let size = frame.len();
            for _ in 0..1 + next() % 4 {
                // Most of what decides how to read the rest is at the start
                let at = if next() % 2 == 0 { 4 + next() % 60 } else { 4 + next() % (size - 4) };
                frame[at] ^= 1 << (next() % 8);
            }
            match decoder.decode(&frame) {
                Ok(audio) => {
                    assert!(audio.frames() <= 4096 && audio.samples().iter().all(|s| s.is_finite()));
                    good += 1;
                }
                Err(_) => bad += 1,
            }
        }
    }
    assert!(good > 500 && bad > 500, "{good} and {bad}");
}

/// Everything that a file gives, and how much was lost
fn read(data: &[u8]) -> (Vec<f32>, u64, Reader<Cursor<&[u8]>>) {
    let mut reader = Reader::open(Cursor::new(data)).unwrap();
    let (mut all, mut lost) = (Vec::new(), 0);
    loop {
        let before = reader.position();
        match reader.next_frame() {
            Ok(Some(audio)) => all.extend_from_slice(audio.samples()),
            Ok(None) => return (all, lost, reader),
            Err(_) => lost += reader.position() - before,
        }
    }
}

fn wav(data: &[u8], size: u32) -> Vec<u8> {
    let mut wav = b"RIFF\0\0\0\0WAVELIST\x03\0\0\0abc\0fmt \x10\0\0\0".to_vec();
    wav.extend([1, 0, 2, 0, 0x44, 0xac, 0, 0, 0x10, 0xb1, 2, 0, 4, 0, 16, 0]);
    wav.extend(b"data");
    wav.extend(size.to_le_bytes());
    wav.extend(data);
    wav
}

/// The same as decoding its frames, however it is written and whatever is around them
#[test]
fn it_reads_files() {
    let data = file("stereo_44100.dts");
    let (expected, _) = decode(&data);
    // Each frame starts in another word, also with 14 bits
    let mut written = four_ways(&[]);
    for frame in Frames::new(&data) {
        written.iter_mut().zip(four_ways(frame)).for_each(|((_, all), (_, frame))| all.extend(frame));
    }
    for (packing, written) in written {
        let size = written.len() as u32;
        let silence = [vec![0; 300_000], written.clone()].concat();
        // In a CD, a track starts in the middle of a frame
        let middle = [vec![0; 100], written[201..701].to_vec(), written.clone()].concat();
        let after = [wav(&written, size), b"LIST\x04\0\0\0abcd".to_vec()].concat();
        let ways = [written.clone(), silence.clone(), middle, wav(&written, size), wav(&silence, 0), after];
        for (i, file) in ways.iter().enumerate() {
            assert!(is_dts(Cursor::new(file)), "{packing:?} {i}");
            let (got, lost, reader) = read(file);
            assert_eq!((got.len(), lost), (expected.len(), 0), "{packing:?} {i}");
            assert!(got == expected, "{packing:?} {i}");
            assert_eq!((reader.frames(), reader.sample_rate()), (expected.len() as u64 / 2, 44_100));
            assert_eq!((reader.channels(), reader.is_wav()), (Channels::STEREO, i > 2));
            assert!(!reader.is_lossless());
        }
    }
}

/// Frames that do not fill their place are followed by zeros
#[test]
fn it_reads_files_with_filling_between_the_frames() {
    let data = file("mono_256.dts");
    let size = FrameHeader::parse(&data).unwrap().frame_size;
    let filled: Vec<u8> = data.chunks(size).flat_map(|f| [f, &vec![0; 2048 - size][..]].concat()).collect();
    let (got, lost, reader) = read(&filled);
    assert_eq!((got.len(), lost, reader.frames()), (5120, 0, 5120));
    assert!(got == decode(&data).0);
}

/// The files of the encoder of DTS-HD have more frames after the ones of the song
#[test]
fn it_reads_only_the_song_of_a_dtshd() {
    let data = file("mono_256.dts");
    let mut dtshd = Vec::new();
    for (name, chunk) in [(b"DTSHDHDR", &[0; 16][..]), (b"STRMDATA", &data), (b"BLACKOUT", &data[..344])] {
        dtshd.extend(name);
        dtshd.extend((chunk.len() as u64).to_be_bytes());
        dtshd.extend(chunk);
    }
    let (got, lost, reader) = read(&dtshd);
    assert_eq!((got.len(), lost, reader.frames()), (5120, 0, 5120));
    assert!(got == decode(&data).0 && !reader.is_wav());
}

#[test]
fn a_jump_gives_the_same_as_without_it() {
    let once = file("51_754.dts");
    let data = once.repeat(8);
    // With frames of several sizes it has to keep where they are
    let other = [&file("mono_256.dts")[..], &file("mono_256.dts")[..344]].concat();
    let uneven: Vec<u8> = other.chunks(344).enumerate().flat_map(|(i, f)| [f, &vec![0; i % 3 * 4]].concat()).collect();
    let uneven = uneven.repeat(12);
    for data in [data, uneven] {
        let (all, lost, mut reader) = read(&data);
        let (channels, frames) = (reader.channels().count(), reader.frames());
        assert_eq!((all.len() as u64, lost), (frames * channels as u64, 0));
        for to in [0, 1, 511, 512, 513, 20_000, 7, frames - 1, 30_011, frames, 0] {
            reader.seek(to).unwrap();
            assert_eq!(reader.position(), to);
            let mut got = Vec::new();
            while let Some(audio) = reader.next_frame().unwrap() {
                got.extend_from_slice(audio.samples());
            }
            let expected = &all[to as usize * channels..];
            assert_eq!(got.len(), expected.len(), "from {to}");
            let worst = got.iter().zip(expected).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(worst < 1e-6, "{worst} from {to}");
        }
        reader.seek(frames + 10).unwrap();
        assert!(reader.next_frame().unwrap().is_none());
    }
}

/// What is lost is counted, so that the rest sounds in its place
#[test]
fn a_file_with_damaged_frames_goes_on() {
    let data = file("mono_256.dts").repeat(6);
    let (all, ..) = read(&data);
    let mut damaged = data.clone();
    damaged[20 * 344..21 * 344 + 100].fill(0xaa);
    let (got, lost, reader) = read(&damaged);
    assert_eq!((reader.frames(), lost), (30_720, 1024));
    assert_eq!(got.len() as u64 + lost, 30_720);
    assert_eq!(got[..20 * 512], all[..20 * 512]);
    assert_eq!(got[got.len() - 18_000..], all[all.len() - 18_000..]);

    // Also when there is nothing, which is not the filling that some files have
    let mut hole = data.clone();
    hole[30 * 344..33 * 344].fill(0);
    let (got, lost, _) = read(&hole);
    assert_eq!((got.len() as u64, lost), (30_720 - 1536, 1536));
    assert_eq!(got[got.len() - 13_000..], all[all.len() - 13_000..]);

    // What is damaged before the place of a jump is not lost
    let mut reader = Reader::open(Cursor::new(&damaged[..])).unwrap();
    reader.seek(23 * 512).unwrap();
    let audio = reader.next_frame().unwrap().unwrap();
    assert_eq!(audio.samples(), &all[23 * 512..24 * 512]);

    // Cut short, what is there
    let (got, lost, reader) = read(&data[..data.len() - 100]);
    assert_eq!((got.len(), lost, reader.frames()), (30_720 - 512, 0, 30_720 - 512));
}

#[test]
fn other_files_are_not_dts() {
    let mut random = 0x1234_5678u32;
    let noise: Vec<u8> = (0..400_000)
        .map(|_| {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            random as u8
        })
        .collect();
    // With a sync word by chance
    let mut chance = noise.clone();
    chance[1000..1008].copy_from_slice(&file("mono_256.dts")[..8]);
    for data in [noise, chance, vec![0; 5_000_000], Vec::new(), b"RIFF".to_vec(), b"DTSHDHDR".to_vec()] {
        for data in [wav(&data, data.len() as u32), data] {
            assert!(!is_dts(Cursor::new(&data)));
            assert!(Reader::open(Cursor::new(&data)).is_err());
        }
    }
}

/// It never panics, and it always ends
#[test]
fn a_reader_survives_any_file() {
    let mut random = 0x1234_5678u32;
    let mut next = move || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize
    };
    let mut opened = 0;
    for name in ["51_754.dts", "stereo_44100.dts", "mono_256.dts", "prediction.dts"] {
        let data = wav(&file(name), 1_000_000);
        for _ in 0..250 {
            let mut data = data.clone();
            for _ in 0..1 + next() % 12 {
                let at = next() % data.len();
                data[at] = next() as u8;
            }
            data.truncate(data.len() - next() % 3 * (next() % data.len()) / 2);
            let Ok(mut reader) = Reader::open(Cursor::new(&data[..])) else { continue };
            opened += 1;
            for _ in 0..2 {
                let (mut calls, mut last) = (0, reader.position());
                loop {
                    calls += 1;
                    assert!(calls < 1000 && reader.position() >= last);
                    last = reader.position();
                    match reader.next_frame() {
                        Ok(None) => break,
                        Ok(Some(audio)) => assert!(audio.samples().iter().all(|s| s.is_finite())),
                        Err(_) => {}
                    }
                }
                reader.seek(next() as u64 % (reader.frames() + 1)).unwrap();
            }
        }
    }
    assert!(opened > 500, "{opened}");
}
