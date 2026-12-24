// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! AC-3 and E-AC-3 with the files of `tests/ac3`, which are tones and noise made for this (see its README)

use nepantla_codecs::ac3::{AccessUnits, Decoder, Format, FrameHeader, Options, Reader, StreamType};
use nepantla_codecs::{Channels, Error};
use std::io::Cursor;

fn file(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/ac3/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// All the samples, with the channels
fn decode(data: &[u8]) -> (Vec<f32>, Channels) {
    let (mut decoder, mut all, mut channels) = (Decoder::new(), Vec::new(), Channels::NONE);
    for unit in AccessUnits::new(data) {
        let audio = decoder.decode(unit).unwrap();
        all.extend_from_slice(audio.samples());
        channels = audio.channels();
    }
    (all, channels)
}

fn surround() -> Channels {
    use Channels as C;
    C::STEREO | C::FRONT_CENTER | C::LFE | C::SIDE_LEFT | C::SIDE_RIGHT
}

/// The same samples as another decoder, up to the rounding to 16 bits. These files ask for no noise in the place of
/// the mantissas with no bits, so there is only one right answer
#[test]
fn it_gives_the_same_as_another_decoder() {
    let files = [
        ("51_448", 48_000, surround(), 448),
        ("stereo_192", 48_000, Channels::STEREO, 192),
        ("stereo_44100", 44_100, Channels::STEREO, 128),
        ("stereo_32000", 32_000, Channels::STEREO, 64),
        ("mono_96", 48_000, Channels::FRONT_CENTER, 96),
    ];
    for (name, rate, channels, kbps) in files {
        let data = file(&format!("{name}.ac3"));
        let h = FrameHeader::parse(&data).unwrap();
        assert_eq!((h.format, h.stream_type, h.substream), (Format::Ac3, StreamType::Independent, 0));
        assert_eq!((h.sample_rate, h.channels, h.frames, h.dual_mono), (rate, channels, 1536, false), "{name}");
        // Exact, or one word less at 44.1 kHz
        let size = kbps * 1000 / 8 * 1536 / rate as usize;
        assert!(h.frame_size == size || h.frame_size == size / 2 * 2, "{name}: {}", h.frame_size);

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

/// Each tone is in its channel. In this one the encoder leaves the noise on
#[test]
fn eac3_has_each_tone_in_its_channel() {
    let data = file("51_384.eac3");
    let h = FrameHeader::parse(&data).unwrap();
    assert_eq!((h.format, h.sample_rate, h.frames, h.channels), (Format::Eac3, 48_000, 1536, surround()));
    let (samples, channels) = decode(&data);
    assert_eq!(channels, surround());
    let tones = [300.0, 500.0, 700.0, 50.0, 1100.0];
    let amplitudes = [0.3, 0.3, 0.2, 0.3, 0.2];
    let frames: Vec<&[f32]> = samples.chunks_exact(6).skip(1920).take(9600).collect();
    for (channel, (hz, amplitude)) in tones.into_iter().zip(amplitudes).enumerate() {
        let level = |hz: f64| {
            let (re, im) = frames.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, f)| {
                let (s, c) = (2.0 * std::f64::consts::PI * hz * i as f64 / 48_000.0).sin_cos();
                (re + f[channel] as f64 * c, im + f[channel] as f64 * s)
            });
            2.0 * (re * re + im * im).sqrt() / frames.len() as f64
        };
        assert!((level(hz) - amplitude).abs() < 0.002, "channel {channel}: {} at {hz} Hz", level(hz));
        for other in tones.into_iter().filter(|t| *t != hz) {
            assert!(level(other) < 0.002, "channel {channel}: {} at {other} Hz", level(other));
        }
    }
}

/// Coming from another place, everything is the same from the second access unit on: the first one needs what goes
/// before it
#[test]
fn it_gives_the_same_after_a_seek() {
    for name in ["51_448.ac3", "stereo_192.ac3", "51_384.eac3"] {
        let data = file(name);
        let units: Vec<&[u8]> = AccessUnits::new(&data).collect();
        let (all, channels) = decode(&data);
        let size = 1536 * channels.count();
        let mut decoder = Decoder::new();
        decoder.decode(units[0]).unwrap();
        decoder.reset();
        decoder.decode(units[2]).unwrap();
        assert_eq!(decoder.decode(units[3]).unwrap().samples(), &all[3 * size..4 * size], "{name}");
    }
}

#[test]
fn it_finds_the_frames_among_other_things() {
    let data = file("stereo_192.ac3");
    let units: Vec<&[u8]> = AccessUnits::new(&data).collect();
    assert_eq!((units.len(), units.concat()), (8, data.clone()));

    // Rubbish in front with something that looks like a header, and half a frame at the end
    let mut other = vec![0x0b, 0x77, 0x0b, 0x77, 1, 2, 0x14, 0x40, 0x4b, 9, 9, 9];
    other.extend([7; 1000]);
    other.extend(&data);
    other.extend(&data[..300]);
    let mut found = AccessUnits::new(&other);
    assert_eq!(found.by_ref().collect::<Vec<_>>(), units);
    assert!(found.remaining().is_empty());

    // Several in the same packet, and some filling after them
    let mut packet = data[..768 * 3].to_vec();
    packet.extend([0; 5]);
    let (all, _) = decode(&data);
    let mut decoder = Decoder::new();
    assert_eq!(decoder.decode(&packet).unwrap().samples(), &all[..1536 * 2 * 3]);
}

#[test]
fn a_damaged_frame_is_an_error_and_the_next_one_goes_on() {
    let data = file("stereo_192.ac3");
    let (all, _) = decode(&data);
    let mut units: Vec<Vec<u8>> = AccessUnits::new(&data).map(<[u8]>::to_vec).collect();
    units[2][400] ^= 0x10;
    let mut decoder = Decoder::new();
    let results: Vec<_> = units.iter().map(|u| decoder.decode(u).map(|a| a.samples().to_vec())).collect();
    assert_eq!(results[2], Err(Error::Checksum));
    assert_eq!(results[1].as_deref(), Ok(&all[3072..6144]));
    assert_eq!(results[4].as_deref(), Ok(&all[4 * 3072..5 * 3072]));

    assert_eq!(decoder.decode(&units[0][..500]).err(), Some(Error::Truncated));
    assert_eq!(decoder.decode(&units[0][..5]).err(), Some(Error::Truncated));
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
    let mut decoder = Decoder::with_options(Options { verify: false, ..Default::default() });
    let (mut good, mut bad) = (0, 0);
    for name in ["51_448.ac3", "stereo_192.ac3", "mono_96.ac3", "51_384.eac3"] {
        let data = file(name);
        let units: Vec<&[u8]> = AccessUnits::new(&data).collect();
        for round in 0..1500 {
            let mut unit = units[round % units.len()].to_vec();
            let size = unit.len();
            // Most of what decides how to read the rest is at the start
            for _ in 0..1 + next() % 4 {
                let at = if next() % 2 == 0 { 5 + next() % 60 } else { 5 + next() % (size - 5) };
                unit[at] ^= 1 << (next() % 8);
            }
            match decoder.decode(&unit) {
                Ok(audio) => {
                    assert!(audio.frames() <= 1536 * 40 && audio.samples().iter().all(|s| s.is_finite()));
                    good += 1;
                }
                Err(_) => bad += 1,
            }
        }
    }
    assert!(good > 500 && bad > 500, "{good} and {bad}");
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

/// Also at 44.1 kHz, where the frames have two sizes
#[test]
fn a_reader_knows_the_length_and_seeks_to_any_sample() {
    for name in ["51_448.ac3", "51_384.eac3", "stereo_44100.ac3", "mono_96.ac3"] {
        let data = file(name);
        let (expected, channels) = decode(&data);
        let mut reader = Reader::open(Cursor::new(data)).unwrap();
        let (count, frames) = (channels.count(), reader.frames());
        assert_eq!((reader.channels(), frames as usize), (channels, expected.len() / count), "{name}");
        assert_eq!(rest(&mut reader), expected, "{name}");
        for place in [0, 1, 1535, 1536, 3000, frames - 1537, frames - 1, frames, frames + 5] {
            reader.seek(place).unwrap();
            assert_eq!(reader.position(), place.min(frames));
            let samples = rest(&mut reader);
            assert_eq!(samples, expected[expected.len().min(place as usize * count)..], "{name}: {place}");
        }
    }
}

/// What is missing keeps its place, so that the rest does not come early
#[test]
fn a_reader_goes_on_after_damaged_frames() {
    // The second one has frames of two sizes
    let (good, other) = (file("stereo_192.ac3"), file("stereo_44100.ac3"));
    let (expected, _) = decode(&good);
    for good in [&good, &other] {
        let mut data = good.repeat(3);
        let places: Vec<usize> =
            AccessUnits::new(&data).map(|u| u.as_ptr() as usize - data.as_ptr() as usize).collect();
        let frames = places.len();
        data[places[2] + 100] ^= 1; // the sum is wrong
        data[places[4]..places[6]].fill(0); // two that are not even there
        data.truncate(data.len() - 1);
        let mut reader = Reader::open(Cursor::new(data)).unwrap();
        assert_eq!(reader.frames(), (frames as u64 - 1) * 1536);
        let (mut lost, mut samples) = (Vec::new(), 0);
        loop {
            let before = reader.position();
            match reader.next_frame() {
                Ok(Some(audio)) => samples += audio.frames(),
                Ok(None) => break,
                Err(error) => lost.push((before / 1536, (reader.position() - before) / 1536, error)),
            }
        }
        assert_eq!(lost, [(2, 1, Error::Checksum), (4, 2, Error::Invalid("frames that can not be read"))]);
        assert_eq!(samples, (frames - 4) * 1536);

        // What is damaged before the place of a jump is not lost
        for to in [3, 6] {
            reader.seek(to * 1536).unwrap();
            assert_eq!(reader.next_frame().map(|audio| audio.map(|a| a.frames())), Ok(Some(1536)), "{to}");
            assert_eq!(reader.position(), (to + 1) * 1536);
        }
    }

    // Something before the first frame, and something after the last one
    let data = [&[1; 100_000][..], &good[..], &[7; 300][..]].concat();
    assert_eq!(Reader::open(Cursor::new(data)).err(), Some(Error::Invalid("that is not an AC-3 file")));
    let data = [&[1; 5_000][..], &good[..], &[7; 300][..]].concat();
    assert_eq!(rest(&mut Reader::open(Cursor::new(data)).unwrap()), expected);
}

/// As in what is recorded from a broadcast: every frame comes out with the same channels, each one in its place
#[test]
fn a_reader_keeps_the_same_channels_when_the_file_changes_them() {
    let (stereo, surround_file, mono) = (file("stereo_192.ac3"), file("51_448.ac3"), file("mono_96.ac3"));
    let (two, _) = decode(&stereo);
    // Also with only a few of the other ones: that is not damage
    let long = [stereo.repeat(20), surround_file.clone()].concat();
    for data in [[&stereo[..], &surround_file].concat(), [&surround_file[..], &stereo].concat(), long] {
        let mut reader = Reader::open(Cursor::new(data.clone())).unwrap();
        assert_eq!(reader.channels(), surround());
        let mut all = Vec::new();
        while let Some(audio) = reader.next_frame().unwrap() {
            assert_eq!((audio.channels(), audio.frames()), (surround(), 1536));
            all.extend_from_slice(audio.samples());
        }
        assert_eq!(all.len() as u64, 6 * reader.frames());
        // The second frame of the stereo part, where the one before does not matter
        let at = if data.starts_with(&stereo) { 0 } else { all.len() - two.len() * 3 } + 6 * 1536;
        for (six, two) in all[at..at + 6 * 1536].chunks_exact(6).zip(two[2 * 1536..].chunks_exact(2)) {
            assert_eq!(six, [two[0], two[1], 0.0, 0.0, 0.0, 0.0]);
        }
    }

    // With no centre, what goes there is heard from both sides
    let (one, _) = decode(&mono);
    let mut reader = Reader::open(Cursor::new([&stereo[..], &mono].concat())).unwrap();
    assert_eq!(reader.channels(), Channels::STEREO);
    reader.seek(9 * 1536).unwrap();
    let audio = reader.next_frame().unwrap().unwrap();
    for (pair, x) in audio.samples().chunks_exact(2).zip(&one[1536..]) {
        assert!(pair[0] == pair[1] && (pair[0] - x * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
    }

    // With another sample rate it is not the same song
    let mut reader = Reader::open(Cursor::new([&stereo[..], &file("stereo_32000.ac3")].concat())).unwrap();
    let results: Vec<_> =
        std::iter::from_fn(|| reader.next_frame().map(|a| a.map(|a| a.frames())).transpose()).collect();
    assert!(results[..8].iter().all(|r| *r == Ok(1536)) && results.len() > 8, "{results:?}");
    assert!(
        results[8..].iter().all(|r| *r == Err(Error::Unsupported("another sample rate in the same file"))),
        "{results:?}"
    );
}
