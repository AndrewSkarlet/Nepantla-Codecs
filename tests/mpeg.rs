// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The frames of MPEG audio with the files of `tests/mpeg`, which are tones and noise made for this (see its README)

use nepantla_codecs::mpeg::{declares_its_length, parts, FrameHeader, Reader};
use nepantla_codecs::Error;
use std::io::Cursor;

fn file(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/mpeg/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn open(data: Vec<u8>) -> Reader<Cursor<Vec<u8>>> {
    Reader::open(Cursor::new(data)).unwrap()
}

fn rest(reader: &mut Reader<Cursor<Vec<u8>>>) -> Vec<(Vec<u8>, u64)> {
    let mut all = Vec::new();
    while let Some((data, sample)) = reader.next_packet().unwrap() {
        all.push((data.to_vec(), sample));
    }
    all
}

/// The same frames as ffprobe finds: how many, and the bytes before the first one and after the last one
#[test]
fn it_finds_every_frame_and_seeks_to_them() {
    for (name, layer, sample_rate, says, count, before, after) in [
        ("vbr_22050.mp3", 3, 22_050, false, 60, 0, 0),
        ("info_44100.mp3", 3, 44_100, true, 24, 270, 128),
        ("layer2_48000.mp2", 2, 48_000, false, 21, 0, 0),
    ] {
        let data = file(name);
        let mut reader = open(data.clone());
        let header = *reader.header();
        assert_eq!((header.layer, header.sample_rate, reader.says_its_length()), (layer, sample_rate, says), "{name}");
        let length = header.frames as u64;
        assert_eq!(reader.frames(), count * length, "{name}");
        let all = rest(&mut reader);
        assert!(all.iter().enumerate().all(|(i, (_, sample))| *sample == i as u64 * length), "{name}");
        let bytes: Vec<u8> = all.iter().flat_map(|(data, _)| data.clone()).collect();
        assert!(bytes == data[before..data.len() - after], "{name}");
        assert_eq!(declares_its_length(Cursor::new(&data)), Ok(Some(says)), "{name}");

        for sample in (0..count * length + 2000).step_by(777) {
            let first = (sample / length).min(count);
            assert_eq!(reader.seek(sample), Ok(first * length), "{name}: {sample}");
            assert!(rest(&mut reader) == all[first as usize..], "{name}: {sample}");

            // With enough data before it for a decoder, and one more frame
            let from = reader.seek_to_decode(sample).unwrap() / length;
            let before = &all[from as usize..first as usize];
            let data =
                |frames: &[(Vec<u8>, u64)]| frames.iter().map(|(data, _)| data.len().saturating_sub(38)).sum::<usize>();
            if layer == 3 {
                assert!(
                    from == 0 || data(&before[1..]) >= 511 && data(&before[2..]) < 511,
                    "{name}: {sample}, from {from}"
                );
            } else {
                assert_eq!(from, first.saturating_sub(2), "{name}: {sample}");
            }
            assert!(rest(&mut reader) == all[from as usize..], "{name}: {sample}");
        }
    }
}

/// Several files put together: the first one only says how many frames it has itself
#[test]
fn it_counts_the_frames_of_files_that_were_put_together() {
    let one = file("info_44100.mp3");
    let frames = |data: &[u8]| {
        let mut reader = open(data.to_vec());
        assert_eq!(declares_its_length(Cursor::new(data)), Ok(Some(reader.says_its_length())));
        (reader.says_its_length(), rest(&mut reader).len())
    };
    assert_eq!(frames(&one), (true, 24));
    let tag = [&b"ID3\x04\0\0\0\0\0\x05"[..], &[0xff; 5]].concat();
    let three = [&one[..], &tag, &one, &one].concat();
    assert_eq!(frames(&three), (false, 24 * 3));
    // Something else after it is not a song
    assert_eq!(frames(&[&one[..], &[0; 60_000]].concat()), (true, 24));
    assert!(frames(&[&one[..], &one[one.len() - 2000..]].concat()).0);
}

/// Files of different kinds put together: where each one is
#[test]
fn it_separates_the_parts_of_another_kind() {
    // Without the tags at both ends of the second one. And the last one, saying that it has the other number of channels
    let (first, info, third) = (file("vbr_22050.mp3"), file("info_44100.mp3"), file("layer2_48000.mp2"));
    let info = info[parts(Cursor::new(&info)).unwrap()[0].start as usize..info.len() - 128].to_vec();
    let mut other = first.clone();
    let mut at = 0;
    for (frame, _) in rest(&mut open(first.clone())) {
        other[at + 3] ^= if FrameHeader::parse(&frame).unwrap().channels == 1 { 0xc0 } else { !frame[3] & 0xc0 };
        at += frame.len();
    }
    let tag = [&b"ID3\x04\0\0\0\0\0\x05"[..], &[0xff; 5]].concat();
    let pieces = [first.clone(), [&info[..], &info].concat(), [&third[..], &third].concat(), first.clone(), other];
    for between in [&[][..], &tag, &[7; 50_000]] {
        let (mut data, mut places) = (Vec::new(), Vec::new());
        for piece in &pieces {
            data.extend(between);
            places.push((data.len() as u64, (data.len() + piece.len()) as u64));
            data.extend(piece);
        }
        let found = parts(Cursor::new(&data)).unwrap();
        assert_eq!(found.iter().map(|p| (p.start, p.end)).collect::<Vec<_>>(), places, "{}", between.len());
        assert!(!open(data).is_uniform());
        for (part, piece) in found.iter().zip(&pieces) {
            assert_eq!(part.header, FrameHeader::parse(piece).unwrap());
        }
    }
    // It said how long it is, and there is another song after it, although it is of another kind
    assert_eq!(declares_its_length(Cursor::new([&info[..], &first, &first, &first].concat())), Ok(Some(false)));

    // Only one part: with only one kind, and with a few frames of another one, which are damage
    assert!(open(first.clone()).is_uniform());
    let few = &first[..rest(&mut open(first.clone()))[..20].iter().map(|(frame, _)| frame.len()).sum()];
    for data in [info.clone(), [&info[..], &tag, &info].concat(), [&info[..], few, &info].concat()] {
        let found = parts(Cursor::new(&data)).unwrap();
        assert_eq!(found.iter().map(|p| (p.start, p.end)).collect::<Vec<_>>(), [(0, data.len() as u64)]);
    }
}

#[test]
fn it_skips_what_is_not_a_frame() {
    let good = file("vbr_22050.mp3");
    let all = rest(&mut open(good.clone()));
    // Two tags and some garbage before, and two tags after
    let tag = [&b"ID3\x04\0\0\0\0\0\x05"[..], &[0xff; 5]].concat();
    let mut ape = b"APETAGEX\xd0\x07\0\0\x20\0\0\0\0\0\0\0\0\0\0\0".to_vec();
    ape.extend([0; 8]);
    let data = [&tag[..], &tag, &[7; 40_000], &good, &ape, b"TAG", &[0; 125]].concat();
    assert!(rest(&mut open(data)) == all);

    // A frame without its header, and a file that is cut
    let mut data = good.clone();
    let tenth: usize = all[..10].iter().map(|(data, _)| data.len()).sum();
    data[tenth..tenth + 3].fill(0);
    let mut reader = open(data);
    assert_eq!(reader.frames(), 59 * 576);
    assert!(rest(&mut reader)
        .iter()
        .map(|(data, _)| data)
        .eq(all.iter().map(|(data, _)| data).filter(|d| **d != all[10].0)));
    assert_eq!(open(good[..good.len() - 1].to_vec()).frames(), 59 * 576);
}

#[test]
fn what_is_not_right_is_an_error_and_never_a_panic() {
    let not = Some(Error::Invalid("that is not MPEG audio"));
    assert_eq!(Reader::open(Cursor::new(vec![])).err(), not);
    assert_eq!(Reader::open(Cursor::new(vec![0xff; 5000])).err(), not);
    assert_eq!(declares_its_length(Cursor::new([7; 5000])), Ok(None));
    assert_eq!(FrameHeader::parse(&[0xff, 0xfb]), Err(Error::Truncated));
    assert_eq!(FrameHeader::parse(&[0xff, 0xfb, 0x00, 0]), Err(Error::Invalid("bit rate")));

    let mut random = 0x1234_5678u32;
    let mut next = move || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize
    };
    for _ in 0..300 {
        let mut data = file(["vbr_22050.mp3", "info_44100.mp3", "layer2_48000.mp2"][next() % 3]);
        for _ in 0..next() % 60 {
            let at = next() % data.len();
            data[at] = next() as u8;
        }
        data.truncate(next() % (data.len() * 2));
        let found = parts(Cursor::new(&data)).unwrap_or_default();
        assert!(found.iter().all(|p| p.start < p.end && p.end <= data.len() as u64));
        assert!(found.windows(2).all(|p| p[0].end <= p[1].start && p[0].header != p[1].header));
        if let Ok(mut reader) = Reader::open(Cursor::new(data)) {
            let frames = reader.frames();
            assert_eq!(rest(&mut reader).len() as u64 * reader.header().frames as u64, frames);
            assert!(reader.seek(next() as u64 % (frames + 1)).unwrap() <= frames);
        }
    }
}
