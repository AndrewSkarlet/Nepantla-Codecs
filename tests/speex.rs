// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Speex with the files of `tests/speex`, which are tones and noise made for this (see its README)

use nepantla_codecs::speex::{Decoder, Header, Reader};
use nepantla_codecs::{Channels, Error};
use std::io::Cursor;

fn file(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/speex/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn open(data: Vec<u8>) -> Reader<Cursor<Vec<u8>>> {
    Reader::open(Cursor::new(data)).unwrap()
}

fn rest(reader: &mut Reader<Cursor<Vec<u8>>>) -> Vec<f32> {
    let (mut all, mut at) = (Vec::new(), reader.position());
    while let Some(audio) = reader.next_frame().unwrap() {
        at += audio.frames() as u64;
        all.extend_from_slice(audio.samples());
        assert_eq!(reader.position(), at);
    }
    all
}

/// Every mode gives the same samples as libspeex, up to the rounding of its numbers and the one to 16 bits
#[test]
fn it_gives_the_same_as_the_original_library() {
    let narrow = [0, 1, 2, 3, 5, 7, 9, 10].map(|quality| (format!("narrow_{quality}"), 8_000, 0));
    let wide = [0, 2, 7, 8, 10].map(|quality| (format!("wide_{quality}"), 16_000, 1));
    let others = [("ultra_6".to_string(), 32_000, 2), ("stereo_6".to_string(), 16_000, 1)];
    for (name, sample_rate, mode) in narrow.into_iter().chain(wide).chain(others) {
        let mut reader = open(file(&format!("{name}.spx")));
        let stereo = name.starts_with("stereo");
        let channels = if stereo { Channels::STEREO } else { Channels::FRONT_CENTER };
        let frames_per_packet = 1 + stereo as u32;
        assert_eq!(reader.header(), &Header { sample_rate, channels, mode, frames_per_packet, extra_headers: 0 });
        assert!(reader.comments().len() > 8, "{name}");
        let samples = rest(&mut reader);
        let expected = file(&format!("{name}.s16"));
        assert_eq!(samples.len(), expected.len() / 2, "{name}");
        assert_eq!(reader.frames(), Some((samples.len() / channels.count()) as u64), "{name}");
        for (i, (x, e)) in samples.iter().zip(expected.chunks_exact(2)).enumerate() {
            let e = i16::from_le_bytes([e[0], e[1]]) as f32;
            assert!((x * 32768.0 - e).abs() < 1.2, "{name}: sample {i} is {} and not {e}", x * 32768.0);
        }
    }
}

/// The packets of another container, without the Ogg
#[test]
fn a_decoder_takes_packets() {
    let data = file("stereo_6.spx");
    let packets = packets(&data);
    let mut decoder = Decoder::new(&Header::parse(&packets[0]).unwrap());
    let mut samples = Vec::new();
    for packet in &packets[2..] {
        let audio = decoder.decode(packet).unwrap();
        assert_eq!((audio.frames(), audio.channels()), (640, Channels::STEREO));
        samples.extend_from_slice(audio.samples());
    }
    // The first ones are the ones that the encoder and the decoder add
    let all = rest(&mut open(data));
    assert_eq!(samples[2 * 223..][..all.len()], all);

    assert_eq!(decoder.decode(&packets[2][..10]).err(), Some(Error::Truncated));
    assert_eq!(decoder.decode(&[]).unwrap().frames(), 0);
    // A mode that does not exist
    assert_eq!(decoder.decode(&[0b0101_0000, 0]).err(), Some(Error::Invalid("mode")));
}

/// The packets of a file with only one stream
fn packets(data: &[u8]) -> Vec<Vec<u8>> {
    let (mut at, mut packets, mut current) = (0, Vec::new(), Vec::new());
    while at < data.len() {
        let count = data[at + 26] as usize;
        let mut from = at + 27 + count;
        for size in &data[at + 27..at + 27 + count] {
            current.extend_from_slice(&data[from..from + *size as usize]);
            from += *size as usize;
            if *size < 255 {
                packets.push(std::mem::take(&mut current));
            }
        }
        at = from;
    }
    packets
}

#[test]
fn what_is_not_right_is_an_error_and_never_a_panic() {
    let error = |data: &[u8]| Reader::open(Cursor::new(data.to_vec())).err();
    assert_eq!(error(b""), Some(Error::Invalid("that is not an Ogg with Speex")));
    assert_eq!(error(&file("wide_7.spx")[..120]), Some(Error::Truncated));
    assert_eq!(Header::parse(b"Speex   1.2"), Err(Error::Truncated));

    let mut random = 0x1234_5678u32;
    let mut next = move || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize
    };
    for name in ["narrow_0", "narrow_2", "narrow_9", "wide_10", "ultra_6", "stereo_6"] {
        let packets = packets(&file(&format!("{name}.spx")));
        let mut decoder = Decoder::new(&Header::parse(&packets[0]).unwrap());
        let (mut good, mut bad) = (0, 0);
        for round in 0..400 {
            let mut packet = packets[2 + round % (packets.len() - 2)].clone();
            for _ in 0..1 + next() % 3 {
                let at = next() % packet.len();
                packet[at] ^= 1 << (next() % 8);
            }
            match decoder.decode(&packet) {
                Ok(audio) => {
                    assert!(audio.samples().iter().all(|s| s.is_finite()), "{name}");
                    good += 1;
                }
                Err(_) => bad += 1,
            }
        }
        assert!(good > 200 && bad > 0, "{name}: {good} and {bad}");
    }
}
