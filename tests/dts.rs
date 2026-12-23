// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The core of DTS with the files of `tests/dts`, which are tones and noise made for this (see its README). What they
//! do not have is in `src/dts/tests.rs`

use nepantla_codecs::dts::{Decoder, FrameHeader, Frames, Packing};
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
    let files =
        [("51_754", 48_000, surround), ("stereo_44100", 44_100, C::STEREO), ("mono_256", 48_000, C::FRONT_CENTER)];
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

/// In a WAV or a CD the 16-bit words are the other way round, or have only 14 bits so that it is not so loud when
/// something plays it as if it were PCM
#[test]
fn it_reads_the_four_ways_to_write_it() {
    let data = file("stereo_44100.dts");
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
    let ways = [
        (Packing::Words, data.clone()),
        (Packing::SwappedWords, swapped(&data)),
        (Packing::Words14, words14.clone()),
        (Packing::SwappedWords14, swapped(&words14)),
    ];
    let expected = decode(&data);
    for (packing, written) in ways {
        assert_eq!(Packing::detect(&written), Some(packing));
        assert_eq!(decode(&packing.unpack(&written)), expected, "{packing:?}");
    }
    assert_eq!(Packing::detect(&[0; 100]), None);
    assert_eq!(Packing::detect(&data[..5]), None);
}

/// Most files made by DTS itself have prediction, and the standard does not have its table
#[test]
fn prediction_needs_the_tables_that_the_standard_leaves_out() {
    let data = file("prediction.dts");
    let mut decoder = Decoder::new();
    let results: Vec<_> = Frames::new(&data).map(|f| decoder.decode(f).err()).collect();
    assert_eq!(results.len(), 8);
    assert!(results[1..].iter().any(|r| matches!(r, Some(Error::Unsupported(_)))));
    assert!(results.iter().flatten().all(|e| matches!(e, Error::Unsupported(_))), "{results:?}");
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
    for name in ["51_754.dts", "stereo_44100.dts", "mono_256.dts"] {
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
