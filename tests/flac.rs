// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! FLAC with the files of `tests/flac`, which are tones and noise made for this (see its README). Each file has the MD5 of
//! its samples, so nothing else is needed to know that they are right

use nepantla_codecs::flac::{Decoder, StreamInfo};
use nepantla_codecs::Error;

const FILES: [&str; 5] =
    ["mid_side_32.flac", "left_side_32.flac", "right_side_32.flac", "reference_32.flac", "small_24.flac"];

/// The `STREAMINFO` block, and what goes after all the blocks
fn file(name: &str) -> (Vec<u8>, Vec<u8>) {
    let data = std::fs::read(format!("{}/tests/flac/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let mut at = 4;
    loop {
        let size = u32::from_be_bytes([0, data[at + 1], data[at + 2], data[at + 3]]) as usize;
        let last = data[at] & 0x80 != 0;
        at += 4 + size;
        if last {
            return (data[8..42].to_vec(), data[at..].to_vec());
        }
    }
}

/// Each frame ends where another one starts, or at the end, and only there its check sum is right
fn frames<'a>(decoder: &mut Decoder, data: &'a [u8]) -> Vec<&'a [u8]> {
    let ends: Vec<_> = (1..data.len()).filter(|i| data[*i..].starts_with(&[0xff, 0xf8])).chain([data.len()]).collect();
    let (mut frames, mut start) = (Vec::new(), 0);
    for end in ends {
        if decoder.decode(&data[start..end]).is_ok() {
            frames.push(&data[start..end]);
            start = end;
        }
    }
    assert_eq!(start, data.len());
    frames
}

#[test]
fn the_samples_are_the_original_ones() {
    for name in FILES {
        let (info, data) = file(name);
        let mut decoder = Decoder::new(&info).unwrap();
        let info = *decoder.info();
        assert_eq!((info.channels, info.bits), (2, if name.contains("32") { 32 } else { 24 }), "{name}");
        let mut samples = Vec::new();
        for frame in frames(&mut decoder, &data) {
            let channels = decoder.decode(frame).unwrap();
            for i in 0..channels[0].len() {
                channels.iter().for_each(|c| samples.extend(&c[i].to_le_bytes()[..info.bits as usize / 8]));
            }
        }
        assert_eq!(Some(samples.len() as u64 / (info.bits / 4) as u64), info.frames, "{name}");
        assert_eq!(Some(md5(&samples)), info.md5, "{name}");
    }
}

#[test]
fn what_is_not_right_is_an_error_and_never_a_panic() {
    assert_eq!(StreamInfo::parse(&[0xff; 33]), Err(Error::Truncated));
    assert!(matches!(StreamInfo::parse(&[0; 34]), Err(Error::Invalid(_))));
    let mut random = 0x1234_5678u32;
    let mut next = move || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize
    };
    for name in FILES {
        let (info, data) = file(name);
        let mut decoder = Decoder::new(&info).unwrap();
        let frames: Vec<_> = frames(&mut decoder, &data).into_iter().map(<[u8]>::to_vec).collect();
        assert_eq!(decoder.decode(&frames[0][..frames[0].len() / 2]), Err(Error::Truncated));
        assert_eq!(decoder.decode(&[]), Err(Error::Truncated));
        for _ in 0..300 {
            let mut frame = frames[next() % frames.len()].clone();
            // Half of them where the frame and its channels start
            let reach = if next() % 2 == 0 { 40 } else { frame.len() };
            for _ in 0..1 + next() % 4 {
                frame[next() % reach] ^= 1 << (next() % 8);
            }
            // It can be the same bit twice
            assert!(decoder.decode(&frame).is_err() || frames.contains(&frame));
        }
        assert!(decoder.decode(&frames[0]).is_ok());
    }
}

/// RFC 1321
fn md5(data: &[u8]) -> [u8; 16] {
    const TURNS: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
    let mut all = data.to_vec();
    all.push(0x80);
    all.resize(all.len().next_multiple_of(64) + if all.len() % 64 > 56 { 64 } else { 0 } - 8, 0);
    all.extend((data.len() as u64 * 8).to_le_bytes());
    let mut state = [0x6745_2301u32, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    for block in all.chunks_exact(64) {
        let word = |i: usize| u32::from_le_bytes(block[4 * i..4 * i + 4].try_into().unwrap());
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (mixed, place) = match i / 16 {
                0 => (b & c | !b & d, i),
                1 => (d & b | !d & c, 5 * i + 1),
                2 => (b ^ c ^ d, 3 * i + 5),
                _ => (c ^ (b | !d), 7 * i),
            };
            let number = ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32;
            let sum = a.wrapping_add(mixed).wrapping_add(number).wrapping_add(word(place % 16));
            (a, d, c, b) = (d, c, b, b.wrapping_add(sum.rotate_left(TURNS[i / 16][i % 4])));
        }
        state =
            [state[0].wrapping_add(a), state[1].wrapping_add(b), state[2].wrapping_add(c), state[3].wrapping_add(d)];
    }
    let mut result = [0; 16];
    state.iter().zip(result.chunks_exact_mut(4)).for_each(|(x, out)| out.copy_from_slice(&x.to_le_bytes()));
    result
}
