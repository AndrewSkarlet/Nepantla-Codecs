// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! AMR with the files of `tests/amr`, which are tones and noise made for this (see its README)

use nepantla_codecs::amr::{Band, Decoder, Reader};
use nepantla_codecs::{Channels, Error};
use std::io::Cursor;

fn file(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/amr/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn open(data: &[u8]) -> Reader<Cursor<Vec<u8>>> {
    Reader::open(Cursor::new(data.to_vec())).unwrap()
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

/// The FNV-1a sum of the samples as the original library writes them: without the lowest bits
fn sum(samples: &[f32], band: Band) -> u64 {
    let mask = if band == Band::Narrow { !7 } else { !3 };
    let bytes = samples.iter().flat_map(|x| ((x * 32768.0) as i16 & mask).to_le_bytes());
    bytes.fold(0xcbf2_9ce4_8422_2325, |sum, byte| (sum ^ byte as u64).wrapping_mul(0x100_0000_01b3))
}

/// Every rate, the pauses, the frames that are lost and the ones that are damaged
#[test]
fn it_gives_the_same_as_the_original_library_bit_by_bit() {
    for (name, band, expected) in [
        ("narrow.amr", Band::Narrow, 0x775d_ce2a_9e24_ec99),
        ("narrow_damaged.amr", Band::Narrow, 0xc5fc_3081_6127_f6cc),
        ("wide.awb", Band::Wide, 0xa375_72c8_575e_0155),
        // The original has mistakes when frames are lost: this is the sum without them
        ("wide_damaged.awb", Band::Wide, 0x84c3_4cd4_0184_2980),
    ] {
        let mut reader = open(&file(name));
        assert_eq!(reader.band(), band, "{name}");
        let samples = rest(&mut reader);
        assert_eq!((samples.len() as u64, reader.frames()), (8 * band.sample_rate() as u64, samples.len() as u64));
        assert_eq!(sum(&samples, band), expected, "{name}: {:x}", sum(&samples, band));
    }
}

/// A packet of MP4 has one frame or more
#[test]
fn a_decoder_takes_packets() {
    for (name, band, start) in [("narrow.amr", Band::Narrow, 6), ("wide.awb", Band::Wide, 9)] {
        let data = file(name);
        let expected = rest(&mut open(&data));
        let mut decoder = Decoder::new(band);
        let audio = decoder.decode(&data[start..]).unwrap();
        assert_eq!((audio.sample_rate(), audio.channels()), (band.sample_rate(), Channels::FRONT_CENTER));
        assert_eq!(audio.samples(), expected);

        // Something that never came sounds like what came before, and fades out
        let (mut frames, length) = (Vec::new(), band.frame_length());
        decoder.reset();
        decoder.decode(&data[start..][..900]).err();
        for _ in 0..30 {
            let audio = decoder.conceal();
            assert_eq!(audio.frames(), length);
            frames.push(audio.samples().iter().map(|x| x * x).sum::<f32>());
        }
        assert!(frames[0] > 0.01 && frames[29] < frames[0] / 100.0, "{name}: {frames:?}");
    }
}

#[test]
fn it_seeks_to_any_sample() {
    for name in ["narrow.amr", "wide.awb"] {
        let mut reader = open(&file(name));
        let all = rest(&mut reader);
        let length = reader.band().frame_length() as u64;
        let end = all.len() as u64;
        // Also right after each pause, where the voice needs to know how loud it was before
        for place in (0..end).step_by(length as usize * 7 + 1).chain([1, 110 * length - 1, end - 3, end + 9]) {
            reader.seek(place).unwrap();
            let samples = rest(&mut reader);
            let expected = &all[all.len().min(place as usize)..];
            assert_eq!(samples.len(), expected.len(), "{name}: {place}");
            // The noise is random, and only that is different
            let far = samples.iter().zip(expected).take(2000).fold(0f32, |most, (a, b)| most.max((a - b).abs()));
            let limit = if place < 50 * length { 0.0 } else { 0.05 };
            assert!(far <= limit, "{name}: {place} is {far} away");
        }
    }
}

#[test]
fn what_is_not_right_is_an_error_and_never_a_panic() {
    let error = |data: &[u8]| Reader::open(Cursor::new(data.to_vec())).err();
    assert_eq!(error(b""), Some(Error::Invalid("that is not an AMR file")));
    assert_eq!(error(b"#!AMR-WB_MC1.0\n\0\0\0\x02"), Some(Error::Unsupported("AMR with several channels")));
    assert_eq!(open(b"#!AMR\n").frames(), 0);
    // The last frame has a part missing, and then something that is not a frame
    let data = file("narrow.amr");
    assert_eq!(open(&data[..data.len() - 1]).frames(), 399 * 160);
    assert_eq!(open(&[&data[..], &[0x6c; 100]].concat()).frames(), 400 * 160);

    let mut decoder = Decoder::new(Band::Wide);
    assert_eq!(decoder.decode(&[0x04; 17]).err(), Some(Error::Truncated));
    assert_eq!(decoder.decode(&[0x54; 17]).err(), Some(Error::Invalid("AMR frame type")));
    assert_eq!(decoder.decode(&[]).unwrap().frames(), 0);

    let mut random = 0x1234_5678u32;
    let mut next = move || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random
    };
    for band in [Band::Narrow, Band::Wide] {
        let mut decoder = Decoder::new(band);
        for round in 0..6000 {
            // For a while with the same rate, and the last bits of the first byte as they come
            let first =
                next() as u8 & 7 | if next() % 4 == 0 { next() as u8 & 0x78 } else { (round / 500 % 9 * 8) as u8 };
            let Ok(size) = band.frame_size(first) else { continue };
            let mut frame = vec![first; size];
            let kind = next() % 4;
            frame[1..]
                .iter_mut()
                .for_each(|b| *b = [next() as u8, 0, 0xff, next() as u8 & next() as u8][kind as usize]);
            let audio = decoder.decode(&frame).unwrap();
            assert_eq!(audio.frames(), band.frame_length());
        }
    }
}

/// Inside of a 3GP, as phones record. The samples are the same as those of the file that it was made from
#[test]
fn it_reads_the_ones_in_a_3gp() {
    for (name, original) in [("narrow.3gp", "narrow.amr"), ("wide.3gp", "wide.awb")] {
        let (data, original) = (file(name), file(original));
        let mut reader = open(&data);
        assert!(reader.is_mp4() && !open(&original).is_mp4());
        let all = rest(&mut open(&original));
        let samples = rest(&mut reader);
        let expected = 2 * reader.band().sample_rate() as usize;
        assert_eq!((samples.len(), reader.frames()), (expected, expected as u64), "{name}");
        assert!(samples == all[..expected], "{name}");
        for to in [0, 1, 7_777, expected as u64 - 1, expected as u64] {
            let mut same = open(&original);
            reader.seek(to).unwrap();
            same.seek(to).unwrap();
            assert_eq!(reader.position(), to);
            let samples = rest(&mut reader);
            assert!(samples == rest(&mut same)[..expected - to as usize], "{name} from {to}");
        }
    }
}

/// The tables of where the pieces are can say anything
#[test]
fn a_3gp_that_is_wrong_does_not_panic_and_ends() {
    let good = file("narrow.3gp");
    let place = |kind: &[u8; 4]| good.windows(4).position(|w| w == kind).unwrap() + 4;
    // Samples of the largest size: what is given is never more than what the file has
    let mut same = good.clone();
    same[place(b"stsz") + 4..][..4].copy_from_slice(&u32::MAX.to_be_bytes());
    same[place(b"stsz") + 8..][..4].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(open(&same).frames() < 3 * 8000);
    let no_audio = [&good[..place(b"stsd") + 12], b"mp4a", &good[place(b"stsd") + 16..]].concat();
    let error = Reader::open(Cursor::new(no_audio)).err();
    assert_eq!(error, Some(Error::Invalid("an MP4 without AMR")));

    let mut random = 0x2545_f491_4f6c_dd1du64;
    let mut next = |below: usize| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        (random >> 20) as usize % below
    };
    let moov = place(b"moov");
    for i in 0..3000 {
        let mut bad = good.clone();
        for _ in 0..1 + next(6) {
            let at = if i % 4 == 0 { next(bad.len()) } else { moov + next(bad.len() - moov) };
            bad[at] = next(256) as u8;
        }
        if let Ok(mut reader) = Reader::open(Cursor::new(bad)) {
            let _ = (reader.next_frame().is_ok(), reader.seek(5000), reader.next_frame().is_ok());
        }
    }
}
