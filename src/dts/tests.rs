// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What no free encoder makes: prediction, vectors, and everything of the lossless part. The frames are written here,
//! as the standard says

use super::*;
use crate::bits::BitWriter;

const PARTS: usize = 2;

/// A frame of the core with one channel, two subframes and a sub-band with something. `levels` are the ones of that
/// sub-band, and `vector` the ones of the tables of D.10
fn core_frame(levels: &[i32; 32], predictor: Option<u32>, vector: Option<u32>, keeps_history: bool) -> Vec<u8> {
    let mut w = BitWriter::default();
    w.put(header::CORE_SYNC, 32);
    // A normal frame of 32 blocks and 200 bytes, with one channel at 48 kHz
    for (value, bits) in [(1, 1), (31, 5), (0, 1), (31, 7), (199, 14), (0, 6), (13, 4), (8, 5), (0, 1)] {
        w.put(value, bits);
    }
    w.put(0, 4 + 3 + 1 + 1 + 2);
    w.put(keeps_history as u32, 1);
    // Perfect reconstruction, version 7, 24 bits
    for (value, bits) in [(1, 1), (7, 4), (0, 2), (5, 3), (0, 2), (0, 4)] {
        w.put(value, bits);
    }
    // Two subframes, one channel, and five sub-bands, the last one with vectors
    for (value, bits) in [(1, 4), (0, 3), (3, 5), (3, 5), (0, 3), (0, 2), (5, 3), (6, 3)] {
        w.put(value, bits);
    }
    for (quantizer, bits) in [1, 2, 2, 2, 2, 3, 3, 3, 3, 3].into_iter().enumerate() {
        // Without a code book, except in the first one, whose book is chosen with 0
        w.put(if quantizer == 0 { 0 } else { (1 << bits) - 1 }, bits);
    }
    w.put(0, 2);
    for levels in levels.chunks(8 * PARTS) {
        w.put(PARTS as u32 - 1, 2);
        w.put(0, 3);
        for band in 0..5 {
            w.put((band == 2 && predictor.is_some()) as u32, 1);
        }
        if let Some(index) = predictor {
            w.put(index, 12);
        }
        for band in 0..4 {
            w.put(if band == 2 { 11 } else { 0 }, 5);
        }
        w.put(0, 1); // No transient in the third one
        w.put(30, 6);
        w.put(if vector.is_some() { 30 } else { 0 }, 6);
        w.put(vector.unwrap_or(0), 10);
        for eight in levels.chunks(8) {
            eight.iter().for_each(|l| w.put_signed(*l, 8));
        }
        w.put(0xffff, 16);
    }
    assert!(w.data.len() < 200);
    w.data.resize(200, 0);
    w.data
}

fn near(a: &[f32], b: &[f32]) {
    assert_eq!(a.len(), b.len());
    let worst = a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    let most = b.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(most > 1e-4 && worst < most * 1e-5, "{worst} of {most}");
}

/// What the samples of a sub-band sound like, with the scale factor of [`core_frame`]
fn sound(state: &mut filter::SynthesisState, band: usize, samples: impl Iterator<Item = f32>) -> Vec<f32> {
    let synthesis = filter::Synthesis::new();
    let mut out = Vec::new();
    for sample in samples {
        let mut bands = [0.0; 32];
        bands[band] = sample * tables::SCALE_6_BITS[30] as f32;
        synthesis.run(&bands, true, state, &mut out);
    }
    out.iter_mut().for_each(|x| *x *= std::f32::consts::FRAC_1_SQRT_2 / (1 << 15) as f32);
    out
}

#[test]
fn a_sub_band_can_be_predicted_from_its_last_samples() {
    let changes: [i32; 32] = std::array::from_fn(|i| [2, -1, 3, 0, -2, 1, -4, 2][i * 5 % 8]);
    let mut decoder = Decoder::new();
    let vector = super::core::prediction_vector(5);
    let step = tables::LOSSY_STEP[11] as f32 / (1 << 22) as f32;
    let (mut state, mut levels) = (filter::SynthesisState::default(), Vec::<f32>::new());
    // The second frame goes on from the samples of the first one, and the third one does not
    for keeps_history in [false, true, false] {
        let got = decoder.decode(&core_frame(&changes, Some(5), None, keeps_history)).unwrap().samples().to_vec();
        if !keeps_history {
            levels.clear();
        }
        let from = levels.len();
        for change in changes {
            let last = |n: usize| levels.len().checked_sub(n).map_or(0.0, |i| levels[i]);
            levels.push(change as f32 + (0..4).map(|i| vector[i] * last(i + 1)).sum::<f32>());
        }
        near(&got, &sound(&mut state, 2, levels[from..].iter().map(|l| l * step)));
    }
}

#[test]
fn the_highest_sub_bands_are_vectors() {
    let mut decoder = Decoder::new();
    let got = decoder.decode(&core_frame(&[0; 32], None, Some(7), false)).unwrap().samples().to_vec();
    // Each subframe starts the vector again
    let samples = || super::core::high_vector(7).take(16);
    near(&got, &sound(&mut filter::SynthesisState::default(), 4, samples().chain(samples())));
}

/// The standard prints one number of them, the first one. The rest are the ones that were measured
#[test]
fn the_tables_that_were_measured_are_whole() {
    assert_eq!(super::core::prediction_vector(0)[0], 9928.0 / 8192.0);
    assert_eq!(crc16(super::core::VECTORS), 25520);
    // All of the last ones can be read
    assert!(super::core::prediction_vector(4095).iter().all(|x| x.abs() < 3.0));
    assert_eq!(super::core::high_vector(1023).filter(|x| x.abs() < 6.0).count(), 32);
}

/// How a set of channels is written in the lossless part
#[derive(Clone, Default)]
struct SetKind {
    /// Speakers, as bits of table 6-22
    mask: u32,
    /// Bits that go apart, for each channel, and how many of them were taken out
    low: Vec<(u32, u32)>,
    /// The two last ones change places, and how much of the first one of each pair is taken from the second one
    pair: Option<i32>,
    /// The order of the fixed predictor, or the reflection coefficients of the adaptive one
    fixed: usize,
    reflection: Vec<i32>,
    /// It is mixed into the sets before, with the same coefficient everywhere
    mixed: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Coding {
    Plain,
    Rice,
    /// Rice, with the largest samples apart
    Hybrid,
    Together,
}

fn with_crc(mut data: Vec<u8>, from: usize) -> Vec<u8> {
    let crc = crc16(&data[from..]);
    data.extend(crc.to_be_bytes());
    data
}

fn unsigned(x: i32) -> u32 {
    (x << 1 ^ x >> 31) as u32
}

const SEGMENTS: usize = 4;
const SEGMENT: usize = 64;

type Pcm = Vec<Vec<i32>>;

/// The -6 dB of clause D.11, as an index of the table
const HALF: usize = 192;

/// How much each channel has when it is mixed into others, with its sign: 1 is that it is added
const MIXED: [(usize, u32); 2] = [(HALF, 1), (150, 0)];

/// The header of a channel set (table 8-4), its residuals and its lowest bits
fn pack_set(kind: &SetKind, pcm: &[Vec<i32>], before: usize, bits: u32) -> (Vec<u8>, Pcm, Pcm) {
    let channels = pcm.len();
    let mut w = BitWriter::default();
    w.put(channels as u32 - 1, 4);
    w.put((1 << channels) - 1, channels as u32);
    for (value, bits) in [(bits - 1, 5), (23, 5), (12, 4), (0, 2), (0, 2)] {
        w.put(value, bits);
    }
    w.put((before == 0) as u32, 1);
    w.put(kind.mixed as u32, 1);
    if kind.mixed {
        w.put(1, 1);
    }
    w.put(1, 1);
    if kind.mixed {
        for _ in 0..before {
            w.put(0x100 | (HALF as u32 + 1), 9);
            (0..channels).for_each(|c| w.put(MIXED[c].1 << 8 | (MIXED[c].0 as u32 + 1), 9));
        }
    }
    w.put(1, 1);
    w.put(kind.mask, 25);

    let mut low = vec![Vec::new(); channels];
    let mut high = pcm.to_vec();
    if !kind.low.is_empty() {
        for (c, (bits, removed)) in kind.low.iter().enumerate() {
            let shift = bits - (*removed > 0) as u32 + removed;
            low[c] = pcm[c].iter().map(|x| (x & ((1 << shift) - 1)) >> removed).collect();
            high[c].iter_mut().for_each(|x| *x >>= shift);
        }
    }
    w.put(kind.pair.is_some() as u32, 1);
    if let Some(k) = kind.pair {
        let bits = usize::BITS - (channels - 1).leading_zeros();
        let mut order: Vec<usize> = (0..channels).collect();
        order.swap(channels - 2, channels - 1);
        order.iter().for_each(|c| w.put(*c as u32, bits));
        high = order.iter().map(|c| high[*c].clone()).collect();
        for two in high.chunks_exact_mut(2) {
            let (a, b) = two.split_at_mut(1);
            b[0].iter_mut().zip(&a[0]).for_each(|(b, a)| *b -= (k * a + 4) >> 3);
            w.put(1, 1);
            w.put(unsigned(k), 7);
        }
    }
    (0..channels).for_each(|_| w.put(kind.reflection.len() as u32, 4));
    if kind.reflection.is_empty() {
        (0..channels).for_each(|_| w.put(kind.fixed as u32, 2));
    }
    for _ in 0..channels {
        kind.reflection.iter().for_each(|r| w.put(unsigned(*r), 8));
    }
    for pcm in &mut high {
        for _ in 0..kind.fixed {
            (1..pcm.len()).rev().for_each(|n| pcm[n] -= pcm[n - 1]);
        }
        let k = xll::prediction(&kind.reflection);
        for n in (k.len()..pcm.len()).rev().filter(|_| !k.is_empty()) {
            let sum: i64 = k.iter().enumerate().map(|(i, k)| k * pcm[n - 1 - i] as i64).sum();
            pcm[n] += ((sum + (1 << 15)) >> 16) as i32;
        }
    }
    if !kind.low.is_empty() {
        let bits: u32 = kind.low.iter().map(|l| l.0).sum::<u32>() * SEGMENT as u32;
        w.put(bits.div_ceil(8), 24);
        kind.low.iter().for_each(|l| w.put(l.0, 4));
        kind.low.iter().for_each(|l| w.put(l.1, 4));
    }
    w.align();
    // The size goes first, so the header is written again after it
    let size = (w.data.len() * 8 + 10).div_ceil(8) + 2;
    let mut all = BitWriter::default();
    all.put(size as u32 - 1, 10);
    w.data.iter().for_each(|b| all.put(*b as u32, 8));
    all.data.resize(size - 2, 0);
    (with_crc(all.data, 0), high, low)
}

/// A whole lossless frame
fn pack_lossless(sets: &[(SetKind, Pcm)], coding: Coding, bits: u32) -> Vec<u8> {
    let split = sets.iter().any(|s| !s.0.low.is_empty());
    let mut headers = Vec::new();
    let mut high = Vec::new();
    let mut low = Vec::new();
    let mut before = 0;
    for (kind, pcm) in sets {
        let (h, residuals, l) = pack_set(kind, pcm, before, bits);
        headers.push(h);
        high.push(residuals);
        low.push(l);
        before += pcm.len();
    }
    let mut sizes = BitWriter::default();
    let mut body = Vec::new();
    for segment in 0..SEGMENTS {
        for (s, (kind, _)) in sets.iter().enumerate() {
            let mut w = BitWriter::default();
            let part = segment * SEGMENT..(segment + 1) * SEGMENT;
            let pcm: Vec<&[i32]> = high[s].iter().map(|x| &x[part.clone()]).collect();
            pack_residuals(&mut w, coding, &pcm, if segment == 0 { kind.reflection.len() } else { 0 }, segment);
            w.align();
            for (c, (bits, _)) in kind.low.iter().enumerate() {
                low[s][c][part.clone()].iter().for_each(|x| w.put(*x as u32, *bits));
            }
            w.align();
            sizes.put(w.data.len() as u32 - 1, 24);
            body.extend(w.data);
        }
    }
    let sizes = with_crc(sizes.data, 0);
    let rest = headers.iter().map(Vec::len).sum::<usize>() + sizes.len() + body.len();

    let mut w = BitWriter::default();
    w.put(0x41a2_9547, 32);
    let size = 4 + 11 + 2;
    for (value, bits) in [(0, 4), (size as u32 - 1, 8), (23, 5), ((size + rest) as u32 - 1, 24)] {
        w.put(value, bits);
    }
    w.put(sets.len() as u32 - 1, 4);
    w.put(SEGMENTS.trailing_zeros(), 4);
    w.put(SEGMENT.trailing_zeros(), 4);
    for (value, bits) in [(23, 5), (0, 2), (split as u32, 1), (24, 5)] {
        w.put(value, bits);
    }
    if split {
        w.put(0, 4);
    }
    w.data.resize(size - 2, 0);
    let mut all = with_crc(w.data, 4);
    headers.into_iter().for_each(|h| all.extend(h));
    all.extend(sizes);
    all.extend(body);
    all
}

/// One segment of a set (8.5.2). `first`: the samples at the start that have their own number of bits
fn pack_residuals(w: &mut BitWriter, coding: Coding, pcm: &[&[i32]], first: usize, segment: usize) {
    const RICE: u32 = 12;
    let together = coding == Coding::Together;
    if segment > 0 {
        w.put((segment > 1) as u32, 1);
    }
    if segment < 2 {
        w.put(together as u32, 1);
        let count = if together { 1 } else { pcm.len() };
        for _ in 0..count {
            w.put((coding != Coding::Plain) as u32, 1);
            match coding {
                Coding::Rice => w.put(0, 1),
                Coding::Hybrid => w.put(1 << 5 | 24, 6),
                _ => {}
            }
        }
        for _ in 0..count {
            let bits = if coding == Coding::Plain { 24 } else { RICE };
            if segment == 0 {
                w.put(if coding == Coding::Plain { 24 } else { 18 }, 5);
            }
            w.put(bits, 5);
        }
    }
    let rice = |w: &mut BitWriter, x: i32, bits: u32| {
        let x = unsigned(x);
        (0..x >> bits).for_each(|_| w.put(0, 1));
        w.put(1, 1);
        w.put(x & ((1 << bits) - 1), bits);
    };
    for pcm in pcm {
        let (start, rest) = pcm.split_at(first);
        for x in start {
            if coding == Coding::Plain {
                w.put(unsigned(*x), 25);
            } else {
                rice(w, *x, 18);
            }
        }
        let apart: Vec<usize> = match coding {
            Coding::Hybrid => (0..rest.len()).filter(|i| unsigned(rest[*i]) >> RICE > 20).take(SEGMENT - 1).collect(),
            _ => Vec::new(),
        };
        if coding == Coding::Hybrid {
            w.put(apart.len() as u32, SEGMENT.trailing_zeros());
            apart.iter().for_each(|i| w.put(*i as u32, SEGMENT.trailing_zeros()));
        }
        for (i, x) in rest.iter().enumerate() {
            match coding {
                Coding::Plain => w.put(unsigned(*x), 25),
                Coding::Hybrid if apart.contains(&i) => w.put(unsigned(*x), 25),
                _ => rice(w, *x, RICE),
            }
        }
    }
}

/// An extension substream with only the lossless part, whose frame starts `at` bytes after the start of `data`
fn substream(data: &[u8], sync: Option<(usize, u32)>) -> Vec<u8> {
    let mut w = BitWriter::default();
    w.put(header::EXTENSION_SYNC, 32);
    let header = 40;
    for (value, bits) in [(0, 8), (0, 2), (1, 1), (header as u32 - 1, 12), ((header + data.len()) as u32 - 1, 20)] {
        w.put(value, bits);
    }
    // One presentation of one asset, without mixing
    for (value, bits) in [(1, 1), (2, 2), (0, 3), (0, 1), (0, 3), (0, 3), (1, 1), (1, 8), (0, 1)] {
        w.put(value, bits);
    }
    w.put(data.len() as u32 - 1, 20);
    // Its description: nothing about what it is, 24 bits, 48 kHz, two channels for two speakers
    for (value, bits) in [(20, 9), (0, 3), (0, 3), (23, 5), (12, 4), (1, 8), (1, 1), (0, 1), (0, 3), (0, 2)] {
        w.put(value, bits);
    }
    w.put(1, 2);
    w.put(data.len() as u32 - 1, 20);
    w.put(sync.is_some() as u32, 1);
    if let Some((at, delay)) = sync {
        for (value, bits) in [(0, 4), (7, 5), (delay, 8), (at as u32, 20)] {
            w.put(value, bits);
        }
    }
    w.put(3, 3);
    assert!(w.data.len() <= header - 2);
    w.data.resize(header - 2, 0);
    let mut all = with_crc(w.data, 5);
    all.extend(data);
    all
}

fn signal(channels: usize, bits: u32) -> Pcm {
    let mut random = 0x2545_f491u32;
    (0..channels)
        .map(|c| {
            let wave = |n: usize| (n as f64 * (0.05 + c as f64 * 0.03)).sin() * 0.4 * (1u32 << (bits - 1)) as f64;
            (0..SEGMENTS * SEGMENT)
                .map(|n| {
                    random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    wave(n) as i32 + (random >> 27) as i32
                })
                .collect()
        })
        .collect()
}

fn check(sets: &[(SetKind, Pcm)], expected: &[(Channels, &[i32])], coding: Coding, bits: u32) {
    let frame = pack_lossless(sets, coding, bits);
    let mut decoder = Decoder::new();
    let audio = decoder.decode(&substream(&frame, Some((0, 0)))).unwrap();
    assert_eq!((audio.sample_rate(), audio.lossless_bits()), (48_000, Some(bits as u8)));
    assert_eq!(audio.channels(), expected.iter().fold(Channels::NONE, |all, e| all | e.0));
    let count = audio.channels().count();
    for (position, pcm) in expected {
        let index = audio.channels().index_of(*position).unwrap();
        let got: Vec<i32> = audio
            .samples()
            .iter()
            .skip(index)
            .step_by(count)
            .map(|x| (x * (1u32 << (bits - 1)) as f32) as i32)
            .collect();
        assert!(got == *pcm, "{position:?}");
    }
}

const STEREO: [Channels; 2] = [Channels::FRONT_LEFT, Channels::FRONT_RIGHT];

fn stereo() -> SetKind {
    SetKind { mask: 0b110, ..Default::default() }
}

#[test]
fn lossless_is_the_original_with_every_coding() {
    for bits in [16, 24] {
        let pcm = signal(2, bits);
        let expected: Vec<_> = STEREO.into_iter().zip(pcm.iter().map(Vec::as_slice)).collect();
        let kinds = [
            SetKind { fixed: 2, ..stereo() },
            SetKind { fixed: 3, pair: Some(-3), ..stereo() },
            SetKind { reflection: vec![-110, 80, 5], ..stereo() },
            SetKind { reflection: vec![-120, 100, 20, -9], pair: Some(5), ..stereo() },
            SetKind { fixed: 1, low: vec![(3, 0), (5, 0)], ..stereo() },
        ];
        for (i, kind) in kinds.into_iter().enumerate() {
            for coding in [Coding::Plain, Coding::Rice, Coding::Hybrid, Coding::Together] {
                println!("{bits} bits, kind {i}, coding {}", coding as u8);
                check(&[(kind.clone(), pcm.clone())], &expected, coding, bits);
            }
        }
    }
}

/// Some of the lowest bits can be taken out after encoding, to make the file smaller: the rest stays in its place
#[test]
fn removed_bits_are_zeros() {
    let mut pcm = signal(2, 24);
    pcm[0].iter_mut().for_each(|x| *x &= !7);
    pcm[1].iter_mut().for_each(|x| *x &= !3);
    let expected: Vec<_> = STEREO.into_iter().zip(pcm.iter().map(Vec::as_slice)).collect();
    let kind = SetKind { fixed: 2, low: vec![(3, 3), (4, 2)], ..stereo() };
    check(&[(kind, pcm.clone())], &expected, Coding::Rice, 24);
}

/// 4.0 whose stereo has the other two channels inside: they are taken out of it
#[test]
fn channels_mixed_into_others_are_taken_out() {
    let all = signal(4, 24);
    let mut mixed = all[..2].to_vec();
    let k = MIXED.map(|(index, added)| {
        let k = (tables::INVERSE_DOWNMIX[HALF - 40] as i64 * tables::DOWNMIX[index] as i64 + (1 << 15)) >> 16;
        if added == 1 {
            k
        } else {
            -k
        }
    });
    for pcm in &mut mixed {
        for (n, x) in pcm.iter_mut().enumerate() {
            let sum = k[0] * all[2][n] as i64 + k[1] * all[3][n] as i64;
            *x += ((sum + (1 << 14)) >> 15) as i32;
        }
    }
    let positions = [STEREO[0], STEREO[1], Channels::BACK_LEFT, Channels::BACK_RIGHT];
    let expected: Vec<_> = positions.into_iter().zip(all.iter().map(Vec::as_slice)).collect();
    let back = SetKind { mask: 0b1_1000_0000, fixed: 1, mixed: true, ..Default::default() };
    let sets = [(SetKind { fixed: 2, ..stereo() }, mixed), (back, all[2..].to_vec())];
    check(&sets, &expected, Coding::Rice, 24);
}

/// The data of a frame can be in the substreams before it (7.5.3)
#[test]
fn lossless_data_can_come_before_it_is_needed() {
    let pcm = signal(2, 24);
    let frame = pack_lossless(&[(SetKind { fixed: 2, ..stereo() }, pcm.clone())], Coding::Rice, 24);
    let stream = [&[9, 9, 9][..], &frame, &frame, &frame].concat();
    let cuts = [3 + frame.len() / 3, 3 + frame.len() * 3 / 2, 3 + frame.len() * 2, stream.len()];
    let mut decoder = Decoder::new();
    let mut from = 0;
    for (i, to) in cuts.into_iter().enumerate() {
        let sync = if i == 0 { Some((3, 1)) } else { None };
        let got = decoder.decode(&substream(&stream[from..to], sync)).map(|a| a.frames());
        // The first one waits for one more
        assert_eq!(got, Ok(if i > 0 { SEGMENTS * SEGMENT } else { 0 }), "{i}");
        from = to;
    }
    // Nor is there anything until a frame starts
    decoder.reset();
    assert_eq!(decoder.decode(&substream(&stream[3..], None)).map(|a| a.frames()), Ok(0));
}

/// Without a core, there is nothing to hear until the lossless part starts: that time is in silence
#[test]
fn a_reader_gives_the_lossless_part_in_its_place() {
    let (count, length) = (40, SEGMENTS * SEGMENT);
    let pcm = signal(2, 24);
    let quiet: Pcm = pcm.iter().map(|c| c.iter().map(|x| x >> 6).collect()).collect();
    // Of two sizes, and each one says that it sounds with the next one
    let frames: Vec<Vec<u8>> = [&pcm, &quiet]
        .map(|pcm| pack_lossless(&[(SetKind { fixed: 2, ..stereo() }, pcm.clone())], Coding::Rice, 24))
        .into_iter()
        .cycle()
        .take(count)
        .collect();
    let file: Vec<u8> = frames.iter().flat_map(|f| substream(f, Some((0, 1)))).collect();
    let mut reader = Reader::open(std::io::Cursor::new(&file)).unwrap();
    assert!(reader.is_lossless() && reader.lossless_bits() == Some(24));
    assert_eq!((reader.frames(), reader.channels()), ((count * length) as u64, Channels::STEREO));

    let mut all = Vec::new();
    while let Some(audio) = reader.next_frame().unwrap() {
        all.extend_from_slice(audio.samples());
    }
    assert_eq!(all.len(), 2 * count * length);
    for (i, unit) in all.chunks(2 * length).enumerate() {
        let expected = [&pcm, &quiet][(i + 1) % 2];
        let right = |(n, x): (usize, &f32)| *x == expected[n % 2][n / 2] as f32 / (1 << 23) as f32;
        assert!(if i == 0 { unit.iter().all(|x| *x == 0.0) } else { unit.iter().enumerate().all(right) }, "{i}");
    }
    for to in [0, 5, length * 7 + 3, length * 39] {
        reader.seek(to as u64).unwrap();
        let audio = reader.next_frame().unwrap().unwrap();
        assert_eq!(audio.samples(), &all[2 * to..][..audio.samples().len()], "from {to}");
    }
}

#[test]
fn damaged_lossless_data_is_an_error_and_never_a_panic() {
    let pcm = signal(4, 24);
    let front = SetKind { reflection: vec![-120, 100, 20, -9], low: vec![(3, 0), (5, 1)], pair: Some(5), ..stereo() };
    let low = vec![(1, 0), (2, 0)];
    let back = SetKind { mask: 0b1_1000_0000, fixed: 1, mixed: true, low, ..Default::default() };
    let sets = [(front, pcm[..2].to_vec()), (back, pcm[2..].to_vec())];
    let mut random = 0x1234_5678u32;
    let mut next = move || {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (random >> 8) as usize
    };
    let (mut good, mut bad) = (0, 0);
    for coding in [Coding::Plain, Coding::Rice, Coding::Hybrid, Coding::Together] {
        let whole = pack_lossless(&sets, coding, 24);
        // Where each part that has a checksum ends: the header, the two sets and the sizes
        let mut ends = vec![0, 17];
        for _ in 0..2 {
            let at = *ends.last().unwrap();
            ends.push(at + (u16::from_be_bytes([whole[at], whole[at + 1]]) >> 6) as usize + 1);
        }
        ends.push(ends[3] + SEGMENTS * 2 * 3 + 2);
        for round in 0..1000 {
            let mut frame = whole.clone();
            for _ in 0..1 + next() % 3 {
                let at = if round % 4 == 0 { next() % frame.len() } else { 4 + next() % (ends[4] - 4) };
                frame[at] ^= 1 << (next() % 8);
            }
            // With the right checksums, what is damaged is read
            for part in ends.windows(2) {
                let (from, to) = (part[0].max(4), part[1] - 2);
                let crc = crc16(&frame[from..to]);
                frame[to..to + 2].copy_from_slice(&crc.to_be_bytes());
            }
            match Decoder::new().decode(&substream(&frame, Some((0, 0)))) {
                Ok(_) => good += 1,
                Err(_) => bad += 1,
            }
        }
    }
    assert!(good > 500 && bad > 500, "{good} and {bad}");
}
