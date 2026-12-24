// Ported to Rust from libmpcdec r495 (mpc_decoder.c, mpc_bits_reader.c and requant.c).
// Copyright (c) 2005-2009, The Musepack Development Team. All rights reserved.
// Under their 3-clause BSD licence, which is in LICENSES/Musepack.txt

//! From the bits of a frame to its sub-bands

use super::tables::*;
use crate::bits::BitReader;
use crate::{Error, Result};

/// Each frame has 36 samples of each sub-band
pub(super) const SLOTS: usize = 36;

/// What a channel has in each sub-band
#[derive(Clone)]
struct Channel {
    /// The quantizer: 0 is silence, and -1 noise
    quantizer: [i32; 32],
    /// Which ones of the three scale factors are the same
    scale_kind: [u8; 32],
    scales: [[i32; 3]; 32],
    /// The first scale factor does not come from the one before (version 8)
    fresh: [bool; 32],
    samples: [[i16; SLOTS]; 32],
}

/// What stays from a frame to the next one
pub(super) struct FrameDecoder {
    /// The highest sub-band there can be
    highest: usize,
    has_mid_side: bool,
    mid_side: [bool; 32],
    channels: [Channel; 2],
    last_bands: i32,
    noise: Noise,
    sizes: Sizes,
}

/// After a jump in version 7, a scale factor is not known until one comes that does not depend on the others
const UNKNOWN: i32 = 0x0101_0101;

impl FrameDecoder {
    pub fn new(highest: usize, has_mid_side: bool) -> Self {
        let channel = Channel {
            quantizer: [0; 32],
            scale_kind: [0; 32],
            scales: [[0; 3]; 32],
            fresh: [true; 32],
            samples: [[0; SLOTS]; 32],
        };
        let channels = [channel.clone(), channel];
        Self {
            highest,
            has_mid_side,
            mid_side: [false; 32],
            channels,
            last_bands: 0,
            noise: Noise(1, 1),
            sizes: Sizes::new(),
        }
    }

    /// Before the first frame, or before one that does not follow the last one
    pub fn restart(&mut self, from_the_start: bool) {
        for c in &mut self.channels {
            c.scales = [[if from_the_start { 0 } else { UNKNOWN }; 3]; 32];
        }
    }

    /// A frame with nothing
    pub fn silence(&mut self) {
        self.channels.iter_mut().for_each(|c| c.quantizer = [0; 32]);
    }

    /// A frame of version 7
    pub fn read_7(&mut self, b: &mut BitReader<'_>) -> Result<()> {
        let mut bands = 0;
        for band in 0..=self.highest {
            for c in &mut self.channels {
                let change = if band == 0 { 4 } else { code(b, HEADER_CODES)? as i32 };
                c.quantizer[band] = if change == 4 { b.read(4)? as i32 } else { c.quantizer[band - 1] + change };
                if !(-1..=17).contains(&c.quantizer[band]) {
                    return Err(Error::Invalid("quantizer"));
                }
            }
            if self.channels.iter().any(|c| c.quantizer[band] != 0) {
                if self.has_mid_side {
                    self.mid_side[band] = b.flag()?;
                }
                bands = band + 1;
            }
        }
        for band in 0..bands {
            for c in self.channels.iter_mut().filter(|c| c.quantizer[band] != 0) {
                c.scale_kind[band] = code(b, SCALE_KIND_CODES)? as u8;
            }
        }
        for band in 0..bands {
            for c in self.channels.iter_mut().filter(|c| c.quantizer[band] != 0) {
                let mut last = c.scales[band][2];
                for (i, scale) in c.scales[band].iter_mut().enumerate() {
                    if !repeats(c.scale_kind[band], i) {
                        last = match code(b, SCALE_CODES)? {
                            8 => b.read(6)? as i32,
                            change => last.saturating_add(change as i32),
                        };
                    }
                    *scale = last;
                }
                c.scales[band].iter_mut().filter(|s| **s > 1024).for_each(|s| *s = 0x8080);
            }
        }
        for band in 0..bands {
            for c in &mut self.channels {
                let samples = &mut c.samples[band];
                let quantizer = c.quantizer[band];
                match quantizer {
                    -1 => self.noise.fill(samples),
                    0 => {}
                    1..=7 => {
                        let codes = SAMPLE_CODES[quantizer as usize - 1][b.read(1)? as usize];
                        let (together, levels) = [(3, 3), (2, 5), (1, 0)][(quantizer as usize - 1).min(2)];
                        for samples in samples.chunks_exact_mut(together) {
                            let mut value = code(b, codes)? as i16;
                            if together > 1 {
                                for s in samples {
                                    *s = value % levels - levels / 2;
                                    value /= levels;
                                }
                            } else {
                                samples[0] = value;
                            }
                        }
                    }
                    _ => {
                        for s in samples {
                            *s = (b.read(quantizer as u32 - 1)? as i32 - middle(quantizer)) as i16;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// A frame of version 8. `first`: it is the first one of its packet, and does not depend on others
    pub fn read_8(&mut self, b: &mut BitReader<'_>, first: bool) -> Result<()> {
        let bands = if first {
            truncated_binary(b, self.highest as u32 + 2)? as i32
        } else {
            let bands = self.last_bands + canonical(b, &BANDS)? as i32;
            if bands > 32 {
                bands - 33
            } else {
                bands
            }
        };
        if bands > self.highest as i32 + 1 {
            return Err(Error::Invalid("number of sub-bands"));
        }
        self.last_bands = bands;
        let bands = bands as usize;

        for band in (0..bands).rev() {
            for c in &mut self.channels {
                let above = if band + 1 < bands { c.quantizer[band + 1] } else { 0 };
                let quantizer = above + canonical(b, &QUANTIZERS[(above > 2) as usize])? as i32;
                c.quantizer[band] = if quantizer > 15 { quantizer - 17 } else { quantizer };
            }
        }
        self.channels.iter_mut().for_each(|c| c.quantizer[bands..].fill(0));
        if self.has_mid_side {
            let used: Vec<usize> = (0..bands).filter(|i| self.channels.iter().any(|c| c.quantizer[*i] != 0)).collect();
            let all = used.len() as u32;
            let count = truncated_binary(b, all + 1)?;
            let mut flags = if count > 0 && count < all { choice(b, count.min(all - count), all)? } else { 0 };
            if count * 2 > all {
                flags = !flags;
            }
            for (i, band) in used.iter().rev().enumerate() {
                self.mid_side[*band] = flags >> i & 1 != 0;
            }
        }

        if first {
            self.channels.iter_mut().for_each(|c| c.fresh = [true; 32]);
        }
        for band in 0..bands {
            let count = self.channels.iter().filter(|c| c.quantizer[band] != 0).count();
            if count > 0 {
                let kinds = canonical(b, &SCALE_KINDS[count - 1])? as u8;
                for (i, c) in self.channels.iter_mut().filter(|c| c.quantizer[band] != 0).enumerate() {
                    c.scale_kind[band] = kinds >> (2 * (count - 1 - i)) & 3;
                }
            }
        }
        for band in 0..bands {
            for c in self.channels.iter_mut().filter(|c| c.quantizer[band] != 0) {
                let mut last = c.scales[band][2];
                for i in 0..3 {
                    if i == 0 && std::mem::take(&mut c.fresh[band]) {
                        last = b.read(7)? as i32 - 6;
                    } else if i == 0 || !repeats(c.scale_kind[band], i) {
                        let mut change = canonical(b, &SCALES[(i == 0) as usize])? as i32;
                        if i == 0 && change == 64 {
                            change += b.read(6)? as i32;
                        } else if i > 0 && change == 31 {
                            change = 64 + b.read(6)? as i32;
                        }
                        last = ((last - 25 + change) & 127) - 6;
                    }
                    c.scales[band][i] = last;
                }
            }
        }
        for band in 0..bands {
            for c in &mut self.channels {
                match c.quantizer[band] {
                    -1 => self.noise.fill(&mut c.samples[band]),
                    0 => {}
                    quantizer => samples_8(b, quantizer, &mut c.samples[band])?,
                }
            }
        }
        Ok(())
    }

    /// The samples of each channel in each sub-band, from the lowest
    pub fn bands(&self, slot: usize) -> [[f32; 32]; 2] {
        let mut out = [[0.0; 32]; 2];
        let [left, right] = &mut out;
        for (band, (left, right)) in left.iter_mut().zip(right).enumerate().take(self.highest + 1) {
            let [a, b] = [0, 1].map(|i| {
                let (c, quantizer) = (&self.channels[i], self.channels[i].quantizer[band]);
                if quantizer == 0 {
                    return 0.0;
                }
                self.sizes.of(quantizer, c.scales[band][slot / 12]) * c.samples[band][slot] as f32
            });
            (*left, *right) = if self.mid_side[band] { (a + b, a - b) } else { (a, b) };
        }
        out
    }
}

/// Whether a scale factor is the same as the one before
fn repeats(kind: u8, index: usize) -> bool {
    match index {
        1 => kind & 2 != 0,
        2 => kind & 1 != 0,
        _ => false,
    }
}

/// The samples of a sub-band in version 8
fn samples_8(b: &mut BitReader<'_>, quantizer: i32, samples: &mut [i16; SLOTS]) -> Result<()> {
    // How large the last samples were decides the code book
    let limit = [0, 0, 3, 0, 0, 1, 3, 4, 8].get(quantizer as usize).copied().unwrap_or(0);
    let mut before = 2 * limit;
    match quantizer {
        1 => {
            for samples in samples.chunks_exact_mut(18) {
                let count = canonical(b, &PULSES)? as u32;
                let mut places = if count > 0 && count < 18 { choice(b, count.min(18 - count), 18)? } else { 0 };
                if count > 9 {
                    places = !places;
                }
                for (i, s) in samples.iter_mut().enumerate() {
                    *s = if places >> (17 - i) & 1 != 0 { b.read(1)? as i16 * 2 - 1 } else { 0 };
                }
            }
        }
        2 => {
            for samples in samples.chunks_exact_mut(3) {
                let mut value = canonical(b, &SAMPLES[0][(before > limit) as usize])? as i16;
                before >>= 1;
                for s in samples {
                    *s = value % 5 - 2;
                    value /= 5;
                    before += s.unsigned_abs() as u32;
                }
            }
        }
        3 | 4 => {
            for samples in samples.chunks_exact_mut(2) {
                let both = canonical(b, &PAIRS[quantizer as usize - 3])?;
                samples.copy_from_slice(&[(both << 4 >> 4) as i16, (both >> 4) as i16]);
            }
        }
        5..=8 => {
            let books = &SAMPLES[quantizer as usize - 4];
            for s in samples {
                *s = canonical(b, &books[(before > limit) as usize])? as i16;
                before = (before >> 1) + s.unsigned_abs() as u32;
            }
        }
        _ => {
            let low = quantizer as u32 - 9;
            for s in samples {
                let high = canonical(b, &LARGE_SAMPLES)? as u8 as i32;
                *s = ((high << low | b.read(low)? as i32) - middle(quantizer)) as i16;
            }
        }
    }
    Ok(())
}

/// What a quantizer adds so that its samples are not negative, from the fifth one on
fn middle(quantizer: i32) -> i32 {
    (1 << (quantizer - 2)) - 1
}

fn code(b: &mut BitReader<'_>, codes: &Codes) -> Result<i8> {
    let next = b.peek16();
    let (_, bits, value) = codes[codes.partition_point(|(lowest, ..)| *lowest > next)];
    b.skip(bits as usize)?;
    Ok(value)
}

fn canonical(b: &mut BitReader<'_>, codes: &Canonical) -> Result<i8> {
    let next = b.peek16();
    let (_, bits, last) = codes.lengths[codes.lengths.partition_point(|(lowest, ..)| *lowest > next)];
    b.skip(bits as usize)?;
    let index = last as i32 - (next >> (16 - bits)) as i32;
    // Two code books count from beyond the end
    let value = usize::try_from(index & 0xff).ok().and_then(|i| codes.values.get(i));
    value.copied().ok_or(Error::Invalid("code"))
}

/// A number below `count`, with as few bits as possible: the first ones have one less
fn truncated_binary(b: &mut BitReader<'_>, count: u32) -> Result<u32> {
    if count < 2 {
        return Ok(0);
    }
    let bits = u32::BITS - (count - 1).leading_zeros();
    let short = ((1u64 << bits) - count as u64) as u32;
    let value = b.read(bits - 1)?;
    Ok(if value < short { value } else { (value << 1 | b.read(1)?) - short })
}

/// Which `k` of the `n` lowest bits are 1
fn choice(b: &mut BitReader<'_>, mut k: u32, n: u32) -> Result<u32> {
    let ways = |n: u32, k: u32| (0..k).fold(1u64, |all, i| all * (n - i) as u64 / (i as u64 + 1)) as u32;
    let mut index = truncated_binary(b, ways(n, k))?;
    let mut chosen = 0;
    for bit in (0..n).rev() {
        if k == 0 {
            break;
        }
        // The ones without this bit go first
        let without = if bit < k { 0 } else { ways(bit, k) };
        if index >= without {
            chosen |= 1 << bit;
            index -= without;
            k -= 1;
        }
    }
    Ok(chosen)
}

/// The noise that takes the place of a sub-band that has only its loudness
struct Noise(u32, u32);

impl Noise {
    fn fill(&mut self, samples: &mut [i16; SLOTS]) {
        for s in samples {
            let next = |bits: u32| bits.count_ones() & 1;
            self.0 = self.0 >> 1 | next(self.0 & 0xf5) << 31;
            self.1 = self.1 << 1 | next(self.1 >> 25 & 0x63);
            // The sum of four numbers is nearer to a bell than one
            let sum: i16 = (self.0 ^ self.1).to_be_bytes().iter().map(|b| *b as i16).sum();
            *s = sum - 510;
        }
    }
}

/// The size of each step of the quantizers from -1 to 17, and of the 256 scale factors
struct Sizes {
    steps: [f32; 19],
    scales: [f32; 256],
}

impl Sizes {
    fn new() -> Self {
        let step = |quantizer: i32| match quantizer {
            -1 => 111.285_962_475_327,
            0..=4 => 65536.0 / (2 * quantizer + 1) as f64,
            _ => 65536.0 / (2 * middle(quantizer) + 1) as f64,
        };
        // The first ones are louder than the full scale, and go at the end of the table
        let scale = |i: i32| 0.832_980_664_765_826_7f64.powi(if i <= 128 { i - 1 } else { i - 257 }) / 32768.0;
        Self {
            steps: std::array::from_fn(|i| step(i as i32 - 1) as f32),
            scales: std::array::from_fn(|i| scale(i as i32) as f32),
        }
    }

    fn of(&self, quantizer: i32, scale: i32) -> f32 {
        self.steps[(quantizer + 1) as usize] * self.scales[(scale & 0xff) as usize]
    }
}

/// The opposite of [`FrameDecoder::read_7`], for the tests
#[cfg(test)]
pub(super) mod testing {
    use super::*;
    use crate::bits::BitWriter;

    #[derive(Clone)]
    pub struct Frame {
        channels: [Channel; 2],
        mid_side: [bool; 32],
        /// The scale factors before this frame
        before: [[i32; 32]; 2],
    }

    pub fn choice(data: &[u8], k: u32, n: u32) -> u32 {
        super::choice(&mut BitReader::new(data), k, n).unwrap()
    }

    fn put(w: &mut BitWriter, codes: &Codes, value: i32) -> bool {
        let found = codes.iter().find(|c| c.2 as i32 == value);
        found.map(|(code, bits, _)| w.put(*code as u32 >> (16 - bits), *bits as u32)).is_some()
    }

    impl Frame {
        pub fn silence() -> Self {
            let d = FrameDecoder::new(1, true);
            Self { channels: d.channels, mid_side: d.mid_side, before: [[0; 32]; 2] }
        }

        /// `below` gives a random number lower than another one
        pub fn random(highest: usize, last: Option<&Frame>, below: &mut impl FnMut(u32) -> u32) -> Self {
            let mut frame = last.cloned().unwrap_or_else(Self::silence);
            for (c, before) in frame.channels.iter_mut().zip(&mut frame.before) {
                c.quantizer = [0; 32];
                for (band, before) in before.iter_mut().enumerate().take(highest + 1) {
                    *before = c.scales[band][2];
                    // Some are silent, and none is noise: its numbers depend on what was before
                    // The highest ones are only reached step by step
                    c.quantizer[band] = match below(24) as i32 {
                        quantizer @ 0..=15 => quantizer,
                        _ if band > 0 => (c.quantizer[band - 1] + 1).min(17),
                        _ => 15,
                    };
                    if c.quantizer[band] == 0 {
                        continue;
                    }
                    c.scale_kind[band] = below(4) as u8;
                    for i in 0..3 {
                        c.scales[band][i] =
                            if repeats(c.scale_kind[band], i) { c.scales[band][i - 1] } else { 20 + below(40) as i32 };
                    }
                    let most = match c.quantizer[band] {
                        quantizer @ 1..=4 => quantizer,
                        quantizer => middle(quantizer),
                    };
                    c.samples[band] = std::array::from_fn(|_| (below(2 * most as u32 + 1) as i32 - most) as i16);
                }
            }
            for band in 0..=highest {
                if frame.channels.iter().any(|c| c.quantizer[band] != 0) {
                    frame.mid_side[band] = below(2) == 1;
                }
            }
            frame
        }

        pub fn put_in(&self, d: &mut FrameDecoder) {
            (d.channels, d.mid_side) = (self.channels.clone(), self.mid_side);
        }

        pub fn write_7(&self, w: &mut BitWriter) {
            let highest = 20;
            for band in 0..=highest {
                for c in &self.channels {
                    let quantizer = c.quantizer[band];
                    if band > 0 {
                        let change = quantizer - c.quantizer[band - 1];
                        if change != 4 && put(w, HEADER_CODES, change) {
                            continue;
                        }
                        put(w, HEADER_CODES, 4);
                    }
                    w.put(quantizer as u32 & 15, 4);
                }
                if self.channels.iter().any(|c| c.quantizer[band] != 0) {
                    w.put(self.mid_side[band] as u32, 1);
                }
            }
            let used = |band: usize| (0..2).filter(move |c| self.channels[*c].quantizer[band] != 0);
            (0..=highest).for_each(|band| {
                used(band).for_each(|c| assert!(put(w, SCALE_KIND_CODES, self.channels[c].scale_kind[band] as i32)));
            });
            for band in 0..=highest {
                for i in used(band) {
                    let c = &self.channels[i];
                    let mut last = self.before[i][band];
                    for (n, scale) in c.scales[band].iter().enumerate() {
                        // A change of 8 is that the whole number comes next
                        let change = scale - last;
                        if !repeats(c.scale_kind[band], n) && (change == 8 || !put(w, SCALE_CODES, change)) {
                            put(w, SCALE_CODES, 8);
                            w.put(*scale as u32, 6);
                        }
                        last = *scale;
                    }
                }
            }
            for band in 0..=highest {
                for c in used(band).map(|c| &self.channels[c]) {
                    let quantizer = c.quantizer[band];
                    if quantizer > 7 {
                        let put = |x: &i16| w.put((*x as i32 + middle(quantizer)) as u32, quantizer as u32 - 1);
                        c.samples[band].iter().for_each(put);
                        continue;
                    }
                    let book = band % 2;
                    w.put(book as u32, 1);
                    let (together, levels) = [(3, 3), (2, 5), (1, 0)][(quantizer as usize - 1).min(2)];
                    for samples in c.samples[band].chunks_exact(together) {
                        let value = match together {
                            1 => samples[0] as i32,
                            _ => samples.iter().rev().fold(0, |all, x| all * levels + *x as i32 + levels / 2),
                        };
                        assert!(put(w, SAMPLE_CODES[quantizer as usize - 1][book], value));
                    }
                }
            }
        }
    }
}
