// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Musepack of version 8 with the files of `tests/musepack`, which are tones and noise made for this (see its README).
//! Version 7 is in `src/musepack/tests.rs`

use nepantla_codecs::musepack::{Info, Reader};
use nepantla_codecs::{Channels, Error};
use std::io::Cursor;

fn file(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/musepack/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// All the samples from where it is
fn rest(reader: &mut Reader<Cursor<Vec<u8>>>) -> Vec<f32> {
    let (mut all, mut at) = (Vec::new(), reader.position());
    while let Some(audio) = reader.next_frame().unwrap() {
        at += audio.frames() as u64;
        assert!(audio.frames() > 0 && audio.frames() <= 1152);
        all.extend_from_slice(audio.samples());
        assert_eq!(reader.position(), at);
    }
    all
}

fn open(data: Vec<u8>) -> Reader<Cursor<Vec<u8>>> {
    Reader::open(Cursor::new(data)).unwrap()
}

/// The same samples as libmpcdec, up to the rounding to 16 bits
#[test]
fn it_gives_the_same_as_the_original_library() {
    for (name, rate, frames) in [("standard_44100", 44_100, 26_460), ("noise_48000", 48_000, 19_200)] {
        let mut reader = open(file(&format!("{name}.mpc")));
        let info = reader.info().clone();
        let expected = Info {
            stream_version: 8,
            sample_rate: rate,
            channels: Channels::STEREO,
            frames,
            replay_gain: Default::default(),
        };
        assert_eq!(info, expected, "{name}");
        let samples = rest(&mut reader);
        assert_eq!(samples.len() as u64, frames * 2, "{name}");
        assert_eq!(reader.next_frame(), Ok(None));
        for (i, (x, e)) in samples.iter().zip(file(&format!("{name}.s16")).chunks_exact(2)).enumerate() {
            let e = i16::from_le_bytes([e[0], e[1]]) as f32;
            assert!((x * 32768.0 - e).abs() < 0.51, "{name}: sample {i} is {} and not {e}", x * 32768.0);
        }
    }
}

/// From any place, and also without the table of the file
#[test]
fn a_seek_gives_the_same_samples() {
    let data = file("standard_44100.mpc");
    let mut without_table = data.clone();
    let table = data.windows(2).position(|w| w == b"SO").unwrap();
    without_table[table..table + 2].copy_from_slice(b"XX");
    for data in [data, without_table] {
        let mut reader = open(data);
        let all = rest(&mut reader);
        for frame in [0, 1, 671, 672, 5000, 26_459, 26_000, 12_345, 1152 * 4, 1152 * 4 - 481] {
            reader.seek(frame).unwrap();
            assert!(rest(&mut reader) == all[frame as usize * 2..], "{frame}");
        }
        for frame in [26_460, u64::MAX] {
            reader.seek(frame).unwrap();
            assert_eq!(reader.next_frame(), Ok(None));
        }
    }
}

#[test]
fn tags_and_other_packets_are_skipped() {
    let data = file("standard_44100.mpc");
    let all = rest(&mut open(data.clone()));
    // An ID3v2 tag of 300 bytes in front, a packet that does not exist, some gain, and rubbish at the end
    let mut other = b"ID3\x03\x00\x00\x00\x00\x02\x2c".to_vec();
    other.resize(310, 0x55);
    let gain = data.windows(3).position(|w| w == [b'R', b'G', 12]).unwrap();
    other.extend(&data[..gain]);
    other.extend(b"ZZ\x08what?");
    other.extend(&data[gain..gain + 4]);
    for value in [(64.82f32 + 7.5) as f64 * 256.0, 20.0 * 256.0 * 16384f64.log10(), 0.0, 0.0] {
        other.extend((value.round() as u16).to_be_bytes());
    }
    other.extend(&data[gain + 12..]);
    other.extend(b"APETAGEX and more");
    let mut reader = open(other);
    let gain = reader.info().replay_gain;
    assert!((gain.track_gain.unwrap() + 7.5).abs() < 0.01 && (gain.track_peak.unwrap() - 0.5).abs() < 0.001);
    assert_eq!((gain.album_gain, gain.album_peak), (None, None));
    // The table is of the file without the new packet, so it is not right and is not used
    reader.seek(20_000).unwrap();
    assert!(rest(&mut reader) == all[40_000..]);
}

#[test]
fn what_is_not_right_is_an_error_and_never_a_panic() {
    let error = |data: &[u8]| Reader::open(Cursor::new(data.to_vec())).err();
    assert_eq!(error(b""), Some(Error::Truncated));
    assert_eq!(error(&[0; 100]), Some(Error::Invalid("that is not Musepack")));
    assert_eq!(
        error(&[b"MP+\x05".as_slice(), &[0; 40]].concat()).map(|e| matches!(e, Error::Unsupported(_))),
        Some(true)
    );
    let data = file("noise_48000.mpc");
    assert_eq!(error(&data[..10]), Some(Error::Truncated));
    let mut wrong = data.clone();
    wrong[12] ^= 1;
    assert_eq!(error(&wrong), Some(Error::Checksum));

    let mut random = 0x1234_5678u32;
    let mut next = move || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize
    };
    let (mut whole, mut damaged) = (0, 0);
    for name in ["standard_44100.mpc", "noise_48000.mpc"] {
        let data = file(name);
        for _ in 0..150 {
            let mut data = data.clone();
            for _ in 0..1 + next() % 5 {
                let at = 20 + next() % (data.len() - 20);
                data[at] ^= 1 << (next() % 8);
            }
            if next() % 4 == 0 {
                data.truncate(20 + next() % (data.len() - 20));
            }
            let Ok(mut reader) = Reader::open(Cursor::new(data)) else { continue };
            let (mut calls, mut errors) = (0, 0);
            for frame in [0, 9000] {
                let _ = reader.seek(frame);
                loop {
                    calls += 1;
                    assert!(calls < 1000, "it has to end");
                    match reader.next_frame() {
                        Ok(Some(audio)) => assert!(audio.samples().iter().all(|s| s.is_finite())),
                        Ok(None) => break,
                        Err(_) => errors += 1,
                    }
                }
            }
            *if errors == 0 { &mut whole } else { &mut damaged } += 1;
        }
    }
    assert!(whole > 30 && damaged > 30, "{whole} and {damaged}");
}
