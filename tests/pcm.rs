// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Where the samples of AIFF and CAF files are, with files made here

use nepantla_codecs::pcm::{find, without_samples, Encoding, Pcm};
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

/// `tag`: how the samples are. `speakers`: with the extensible format
fn rf64(tag: u16, bits: u16, speakers: Option<u32>, samples: &[u8]) -> Vec<u8> {
    let part =
        |kind: &[u8; 4], size: u32, data: &[u8]| [kind, &size.to_le_bytes()[..], data, &[0][..data.len() % 2]].concat();
    let frame = bits / 8 * 2;
    let first = if speakers.is_some() { 0xfffe } else { tag };
    let mut format = [first, 2].map(u16::to_le_bytes).concat();
    format.extend([48_000, 48_000 * frame as u32].map(u32::to_le_bytes).concat());
    format.extend([frame, bits].map(u16::to_le_bytes).concat());
    if let Some(speakers) = speakers {
        format.extend([22, bits].map(u16::to_le_bytes).concat());
        format.extend(speakers.to_le_bytes());
        format.extend([&tag.to_le_bytes()[..], &[0; 14]].concat());
    }
    // The table has the size of another chunk that would not fit
    let sizes = [0, samples.len() as u64, 0].map(u64::to_le_bytes).concat();
    let sizes = [&sizes[..], &1u32.to_le_bytes(), b"long", &5u64.to_le_bytes()].concat();
    let chunks = [
        part(b"ds64", sizes.len() as u32, &sizes),
        part(b"fmt ", format.len() as u32, &format),
        part(b"long", u32::MAX, &[9; 5]),
        part(b"data", u32::MAX, samples),
        part(b"LIST", 4, b"INFO"),
    ];
    [&b"RF64\xff\xff\xff\xffWAVE"[..], &chunks.concat()].concat()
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
            speakers: 0,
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
fn it_finds_the_samples_of_an_rf64() {
    use Encoding::*;
    let samples: Vec<u8> = (1..=240).collect();
    for (tag, bits, speakers, encoding) in [
        (1, 16, None, Signed),
        (1, 24, Some(0x30), Signed),
        (1, 8, None, Unsigned),
        (3, 32, Some(3), Float),
        (6, 8, None, ALaw),
        (7, 8, None, MuLaw),
    ] {
        let data = rf64(tag, bits, speakers, &samples);
        let pcm = look(&data).unwrap();
        let frames = 240 / (bits as u64 / 4);
        assert_eq!((pcm.encoding, pcm.bits, pcm.channels, pcm.sample_rate), (encoding, bits as u32, 2, 48_000));
        assert_eq!((pcm.frames, pcm.frames_present, pcm.speakers), (frames, frames, speakers.unwrap_or(0)));
        assert!(pcm.little_endian);
        // As a WAV, without the samples and with the rest
        let wav = without_samples(Cursor::new(&data)).unwrap().unwrap();
        assert!(wav.starts_with(b"RIFF") && wav[4..8] == (wav.len() as u32 - 8).to_le_bytes());
        assert!(wav.ends_with(b"long\x05\0\0\0\x09\x09\x09\x09\x09\0LIST\x04\0\0\0INFOdata\0\0\0\0"));
    }
    assert_eq!(look(&rf64(2, 8, None, &samples)), None, "ADPCM");
    assert_eq!(without_samples(Cursor::new(b"RIFF\0\0\0\0WAVEdata")), Ok(None));
    let data = rf64(1, 16, None, &samples);
    let cut = look(&data[..data.len() - 12 - 200]).unwrap();
    assert_eq!((cut.frames, cut.frames_present), (60, 10));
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

/// The sizes of the chunks are used to go to the next one: an impossible one ends the file, instead of going back to its start
#[test]
fn an_impossible_size_is_the_end_of_the_chunks() {
    let samples: Vec<u8> = (1..=240).collect();
    for size in [u64::MAX, u64::MAX - 7, u64::MAX - 20, i64::MAX as u64] {
        let mut data = b"caff\0\x01\0\0free".to_vec();
        data.extend(size.to_be_bytes());
        data.extend([0; 64]);
        assert_eq!(look(&data), None);

        // A chunk after the samples, whose size is in the table. The rest of the file is still right
        let mut whole = rf64(1, 16, None, &samples);
        let places: Vec<usize> = (0..whole.len()).filter(|i| whole[*i..].starts_with(b"long")).collect();
        whole[places[0]..places[0] + 4].copy_from_slice(b"last");
        whole[places[1] + 4..places[1] + 8].copy_from_slice(&5u32.to_le_bytes());
        let mut data = whole.clone();
        data.extend(b"last\xff\xff\xff\xff");
        data[places[0] + 4..places[0] + 12].copy_from_slice(&size.to_le_bytes());
        assert_eq!(look(&data), look(&whole));
        assert_eq!(without_samples(Cursor::new(&data)), without_samples(Cursor::new(&whole)));
    }
}

/// Neither is a length of thousands of years: what counts is what there is
#[test]
fn an_impossible_size_of_the_samples_is_until_the_end() {
    let samples: Vec<u8> = (1..=240).collect();
    let whole = look(&rf64(1, 16, None, &samples)).unwrap();
    for (file_size, size) in
        [(None, 1u64 << 60), (Some(1 << 60), 1 << 60), (Some(u64::MAX), u64::MAX), (Some(400), 1 << 32)]
    {
        let mut data = rf64(1, 16, None, &samples);
        if let Some(file_size) = file_size {
            data[20..28].copy_from_slice(&file_size.to_le_bytes());
        }
        data[28..36].copy_from_slice(&size.to_le_bytes());
        let found = look(&data).unwrap();
        assert!(found.frames_present >= whole.frames, "{found:?}");
        assert_eq!(found.frames, found.frames_present, "{size}");
    }
    let data = caf(b"lpcm", 2, 4, 2, 16, Some(1 << 60), &samples);
    let found = look(&data).unwrap();
    assert_eq!((found.frames, found.frames_present), (60, 60));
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
    let files = [
        aiff(2, 10, 16, Some(b"NONE"), &[1; 40]),
        caf(b"lpcm", 0, 4, 2, 16, None, &[1; 40]),
        rf64(1, 16, Some(3), &[1; 40]),
    ];
    for _ in 0..20_000 {
        let mut data = files[next() % 3].clone();
        for _ in 0..1 + next() % 5 {
            let at = 12 + next() % (data.len() - 12);
            data[at] = [next() as u8, 0, 0xff][next() % 3];
        }
        let _ = without_samples(Cursor::new(&data)).unwrap();
        if let Some(pcm) = find(Cursor::new(&data)).unwrap() {
            assert!(pcm.frames_present * pcm.frame_size() as u64 <= data.len() as u64);
        }
    }
}
