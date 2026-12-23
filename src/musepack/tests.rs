// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Version 7, which no encoder of today makes: the files are written here

use std::io::Cursor;

use super::frame::testing::Frame;
use super::*;
use crate::bits::BitWriter;

const HIGHEST: usize = 20;

struct Random(u32);

impl Random {
    fn below(&mut self, count: u32) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        ((self.0 as u64 * count as u64) >> 32) as u32
    }
}

/// A file with these frames, and `last` samples in the last one if it says so
fn file(frames: &[Frame], last: Option<u32>, extra: Option<&Frame>) -> Vec<u8> {
    let mut w = BitWriter::default();
    w.put(u32::from_be_bytes([7, b'+', b'P', b'M']), 32);
    w.put(frames.len() as u32, 32);
    for (value, bits) in [(0, 1), (1, 1), (HIGHEST as u32, 6), (0, 4), (0, 2), (1, 2), (0, 16)] {
        w.put(value, bits);
    }
    // -3.21 dB and a peak of half of the scale, and nothing for the album
    for value in [(-321i16) as u16, 16_384, 0, 0] {
        w.put(value as u32, 16);
    }
    w.put(last.is_some() as u32, 1);
    w.put(last.unwrap_or(0) % 1152, 11);
    w.put(0, 1 + 19 + 8);
    for (i, frame) in frames.iter().chain(extra).enumerate() {
        let mut one = BitWriter::default();
        frame.write_7(&mut one);
        w.put(one.bits() as u32, 20);
        let bits = one.bits();
        let mut b = BitReader::new(&one.data);
        for _ in 0..bits {
            w.put(b.read(1).unwrap(), 1);
        }
        if i + 1 == frames.len() {
            w.put(last.unwrap_or(0) % 1152, 11);
        }
    }
    w.data.resize(w.data.len().next_multiple_of(4), 0);
    swap_words(&w.data)
}

fn frames(count: usize) -> Vec<Frame> {
    let mut random = Random(77);
    let mut last: Option<Frame> = None;
    let mut all = Vec::new();
    for _ in 0..count {
        let frame = Frame::random(HIGHEST, last.as_ref(), &mut |count| random.below(count));
        last = Some(frame.clone());
        all.push(frame);
    }
    all
}

/// What the frames sound like
fn sound(frames: &[Frame]) -> Vec<f32> {
    let (mut decoder, mut synthesis) = (FrameDecoder::new(HIGHEST, true), Synthesis::new());
    let mut all = Vec::new();
    for frame in frames {
        frame.put_in(&mut decoder);
        for slot in 0..SLOTS {
            let bands = decoder.bands(slot);
            let [a, b] = [0, 1].map(|c| synthesis.run(c, &bands[c]));
            all.extend(a.iter().zip(&b).flat_map(|(a, b)| [*a, *b]));
        }
    }
    all
}

fn rest(decoder: &mut Decoder<Cursor<Vec<u8>>>) -> Vec<f32> {
    let mut all = Vec::new();
    while let Some(audio) = decoder.next_frame().unwrap() {
        all.extend_from_slice(audio.samples());
    }
    all
}

#[test]
fn version_7_is_read_and_can_be_searched() {
    let written = frames(150);
    let silence = Frame::silence();
    let expected = sound(&[&written[..], &[silence.clone(), silence]].concat());
    let expected = &expected[DELAY as usize * 2..];
    // How many samples the last frame has. With many, some of them come out after it
    for last in [None, Some(100), Some(1000), Some(1152)] {
        let mut decoder = Decoder::open(Cursor::new(file(&written, last, None))).unwrap();
        let samples = 149 * 1152 + last.unwrap_or(1152 - 481) as usize;
        let info = decoder.info().clone();
        assert_eq!((info.stream_version, info.sample_rate, info.frames), (7, 48_000, samples as u64));
        assert_eq!((info.replay_gain.track_gain, info.replay_gain.track_peak), (Some(-3.21), Some(0.5)));
        let all = rest(&mut decoder);
        assert_eq!(all.len(), samples * 2);
        assert!(all == expected[..samples * 2], "{last:?}");
        for frame in [100_000, 1152 * 40 + 3, 0, samples - 1, 777, 171_000] {
            decoder.seek(frame as u64).unwrap();
            assert!(rest(&mut decoder) == all[frame * 2..], "{last:?} from {frame}");
        }
    }
}

/// The encoder puts one more frame for the samples that come out late
#[test]
fn version_7_uses_the_frame_after_the_last_one() {
    let written = frames(4);
    let expected = sound(&written);
    let mut decoder = Decoder::open(Cursor::new(file(&written[..3], Some(1000), Some(&written[3])))).unwrap();
    let samples = 2 * 1152 + 1000;
    assert!(rest(&mut decoder) == expected[DELAY as usize * 2..][..samples * 2]);
}

#[test]
fn a_damaged_frame_of_version_7_does_not_stop_the_rest() {
    let written = frames(20);
    let whole = file(&written, Some(1152), None);
    let mut random = Random(5);
    let mut errors = 0;
    for _ in 0..200 {
        let mut data = whole.clone();
        let at = 28 + random.below(data.len() as u32 - 28) as usize;
        data[at] ^= 1 << random.below(8);
        let mut decoder = Decoder::open(Cursor::new(data)).unwrap();
        let mut calls = 0;
        loop {
            calls += 1;
            assert!(calls < 100);
            match decoder.next_frame() {
                Ok(Some(audio)) => assert!(audio.samples().iter().all(|s| s.is_finite())),
                Ok(None) => break,
                Err(_) => errors += 1,
            }
        }
    }
    // Most bits are of samples, and any value of them is right
    assert!(errors > 10, "{errors}");
}

/// The numbers of the table of libmpcdec for 5 of 9, and the first and last ones
#[test]
fn a_choice_is_the_same_as_in_the_original() {
    use super::frame::testing::choice;
    assert_eq!(choice(&[0; 4], 5, 9), 0b0_0001_1111);
    assert_eq!(choice(&[0xff; 4], 5, 9), 0b1_1111_0000);
}
