// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Where the samples of AIFF and CAF files are, with files made here

use nepantla_codecs::pcm::{find, Encoding, Pcm};
use std::io::Cursor;

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    [kind, &(data.len() as u32).to_be_bytes()[..], data, &[0][..data.len() % 2]].concat()
}

/// `compression`: for AIFF-C
fn aiff(channels: u16, frames: u32, bits: u16, compression: Option<&[u8; 4]>, samples: &[u8]) -> Vec<u8> {
    // 44 100 as an extended number of 80 bits
    let rate = [0x40, 0x0e, 0xac, 0x44, 0, 0, 0, 0, 0, 0];
    let mut common = [&channels.to_be_bytes()[..], &frames.to_be_bytes(), &bits.to_be_bytes(), &rate].concat();
    compression.inspect(|c| common.extend([&c[..], &[0, 0]].concat()));
    let kind = if compression.is_some() { b"AIFC" } else { b"AIFF" };
    let chunks =
        [chunk(b"NAME", b"odd"), chunk(b"COMM", &common), chunk(b"SSND", &[&[0; 8], samples].concat())].concat();
    chunk(b"FORM", &[&kind[..], &chunks].concat())
}

fn caf(
    format: &[u8; 4],
    flags: u32,
    bytes: u32,
    channels: u32,
    bits: u32,
    size: Option<i64>,
    samples: &[u8],
) -> Vec<u8> {
    let long_chunk = |kind: &[u8; 4], size: i64, data: &[u8]| [&kind[..], &size.to_be_bytes(), data].concat();
    let numbers = [u32::from_be_bytes(*format), flags, bytes, 1, channels, bits].map(u32::to_be_bytes).concat();
    let description = [&48_000f64.to_be_bytes()[..], &numbers].concat();
    let size = size.unwrap_or(samples.len() as i64 + 4);
    [
        &b"caff\0\x01\0\0"[..],
        &long_chunk(b"desc", 32, &description),
        &long_chunk(b"data", size, &[&[0; 4], samples].concat()),
    ]
    .concat()
}

fn look(data: &[u8]) -> Option<Pcm> {
    let mut file = Cursor::new(data);
    let pcm = find(&mut file).unwrap();
    // The samples are where it says
    if let Some(pcm) = pcm {
        assert!(data[pcm.start as usize..].first().is_none_or(|b| *b == 1), "{pcm:?}");
    }
    pcm
}

#[test]
fn it_finds_the_samples() {
    use Encoding::*;
    let samples: Vec<u8> = (1..=240).collect();
    for (compression, bits, encoding, taken, little_endian) in [
        (None, 16, Signed, 16, false),
        (None, 20, Signed, 24, false),
        (Some(b"NONE"), 24, Signed, 24, false),
        (Some(b"sowt"), 16, Signed, 16, true),
        (Some(b"fl32"), 32, Float, 32, false),
        (Some(b"FL64"), 64, Float, 64, false),
        (Some(b"ulaw"), 16, MuLaw, 8, false),
        (Some(b"raw "), 8, Unsigned, 8, false),
    ] {
        let frames = 240 / (taken / 8 * 2) as u64;
        let pcm = look(&aiff(2, frames as u32, bits, compression, &samples)).unwrap();
        let start = pcm.start;
        let expected = Pcm {
            encoding,
            bits: taken,
            little_endian,
            sample_rate: 44_100,
            channels: 2,
            start,
            frames,
            frames_present: frames,
        };
        assert_eq!(pcm, expected, "{compression:?}");
    }
    assert_eq!(look(&aiff(2, 60, 16, Some(b"ima4"), &samples)), None);

    for (flags, bytes, bits, encoding, taken) in
        [(0, 4, 16, Signed, 16), (2, 6, 24, Signed, 24), (3, 8, 32, Float, 32), (2, 8, 24, Signed, 32)]
    {
        let pcm = look(&caf(b"lpcm", flags, bytes, 2, bits, None, &samples)).unwrap();
        assert_eq!((pcm.encoding, pcm.bits, pcm.little_endian), (encoding, taken, flags & 2 != 0));
        assert_eq!((pcm.sample_rate, pcm.frames, pcm.frames_present), (48_000, 240 / bytes as u64, 240 / bytes as u64));
    }
    assert_eq!(look(&caf(b"alac", 0, 0, 2, 16, None, &samples)), None);
    // Without its size: until the end
    assert_eq!(look(&caf(b"lpcm", 2, 4, 2, 16, Some(-1), &samples)).unwrap().frames, 60);
}

#[test]
fn a_file_that_is_cut_has_what_is_left_of_it() {
    let samples: Vec<u8> = (1..=240).collect();
    for data in [aiff(2, 60, 16, None, &samples), caf(b"lpcm", 0, 4, 2, 16, None, &samples)] {
        for left in [0, 3, 4, 101, 239] {
            let pcm = look(&data[..data.len() - 240 + left]).unwrap();
            assert_eq!((pcm.frames, pcm.frames_present, pcm.frame_size()), (60, left as u64 / 4, 4));
        }
        for size in 0..data.len() - 240 {
            assert!(look(&data[..size]).is_none_or(|pcm| pcm.frames_present == 0), "{size}");
        }
    }
}

#[test]
fn it_survives_any_data() {
    let mut random = 0x1234_5678u32;
    let mut next = move || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize
    };
    let files = [aiff(2, 10, 16, Some(b"NONE"), &[1; 40]), caf(b"lpcm", 0, 4, 2, 16, None, &[1; 40])];
    for _ in 0..20_000 {
        let mut data = files[next() % 2].clone();
        for _ in 0..1 + next() % 5 {
            let at = 12 + next() % (data.len() - 12);
            data[at] = [next() as u8, 0, 0xff][next() % 3];
        }
        if let Some(pcm) = find(Cursor::new(&data)).unwrap() {
            assert!(pcm.frames_present * pcm.frame_size() as u64 <= data.len() as u64);
        }
    }
}
