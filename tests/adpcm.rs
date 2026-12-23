// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! ADPCM with the files of `tests/adpcm`, which are tones and noise made for this (see its README)

use nepantla_codecs::adpcm::{Kind, Reader};
use nepantla_codecs::{Channels, Error};
use std::io::Cursor;

fn file(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/adpcm/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn open(data: Vec<u8>) -> Reader<Cursor<Vec<u8>>> {
    Reader::open(Cursor::new(data)).unwrap()
}

/// What is left, as the numbers of 16 bits that it has to be
fn rest(reader: &mut Reader<Cursor<Vec<u8>>>) -> Vec<i16> {
    let (mut all, mut at) = (Vec::new(), reader.position());
    while let Some(audio) = reader.next_frame().unwrap() {
        at += audio.frames() as u64;
        all.extend(audio.samples().iter().map(|x| (x * 32768.0) as i16));
        assert_eq!(reader.position(), at);
    }
    all
}

const FILES: [(&str, Kind, Channels); 4] = [
    ("ima_mono", Kind::Ima, Channels::FRONT_CENTER),
    ("ima_stereo", Kind::Ima, Channels::STEREO),
    ("ms_mono", Kind::Microsoft, Channels::FRONT_CENTER),
    ("ms_stereo", Kind::Microsoft, Channels::STEREO),
];

#[test]
fn it_gives_the_same_as_other_decoders_and_seeks_to_any_sample() {
    for (name, kind, channels) in FILES {
        let mut reader = open(file(&format!("{name}.wav")));
        let header = reader.header();
        assert_eq!(
            (header.kind, header.sample_rate, header.channels, header.block_size),
            (kind, 11_025, channels, 256)
        );
        let expected = file(&format!("{name}.s16"));
        let expected: Vec<i16> = expected.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        assert!(rest(&mut reader) == expected, "{name}");
        let (count, frames) = (channels.count(), reader.frames());
        assert_eq!((frames as usize, reader.frames_present()), (expected.len() / count, Ok(frames)), "{name}");
        for place in (0..frames).step_by(97).chain([frames - 1, frames, frames + 9]) {
            reader.seek(place).unwrap();
            assert!(rest(&mut reader) == expected[expected.len().min(place as usize * count)..], "{name}: {place}");
        }
    }
}

#[test]
fn a_file_that_is_cut_has_what_is_left_of_it() {
    for (name, _, channels) in FILES {
        let data = file(&format!("{name}.wav"));
        let whole = rest(&mut open(data.clone()));
        for size in [data.len() / 2, data.len() - 1, 160] {
            let mut reader = open(data[..size].to_vec());
            assert_eq!(reader.frames() as usize, whole.len() / channels.count());
            let left = rest(&mut reader);
            assert_eq!(reader.frames_present(), Ok((left.len() / channels.count()) as u64), "{name}: {size}");
            assert!(left.len() <= size * 2 && left == whole[..left.len()], "{name}: {size}");
        }
    }
}

#[test]
fn what_is_not_right_is_an_error_and_never_a_panic() {
    let error = |data: &[u8]| Reader::open(Cursor::new(data.to_vec())).err();
    assert_eq!(error(b""), Some(Error::Invalid("that is not a WAV file")));
    let good = file("ms_stereo.wav");
    let mut pcm = good.clone();
    pcm[20] = 1;
    assert_eq!(error(&pcm), Some(Error::Unsupported("a WAV file without ADPCM")));
    assert_eq!(error(&good[..60]), Some(Error::Truncated));

    let mut random = 0x1234_5678u32;
    let mut next = move || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize
    };
    for (name, _, _) in FILES {
        for _ in 0..300 {
            let mut data = file(&format!("{name}.wav"));
            for _ in 0..1 + next() % 30 {
                let at = if next() % 3 == 0 { next() % 100 } else { next() % data.len() };
                data[at] = next() as u8;
            }
            if let Ok(mut reader) = Reader::open(Cursor::new(data)) {
                let _ = reader.seek(next() as u64 % 9000);
                for _ in 0..200 {
                    if matches!(reader.next_frame(), Ok(None)) {
                        break;
                    }
                }
            }
        }
    }
}
