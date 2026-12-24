// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The lossless part of DTS-HD Master Audio, XLL (8)

use super::tables::{DOWNMIX, INVERSE_DOWNMIX, REFLECTION};
use crate::bits::BitReader;
use crate::{Channels, Error, Result};

const SYNC: u32 = 0x41a2_9547;

/// More samples than any frame has: the longest one of the core lasts 4096 at 48 kHz
const LONGEST_FRAME: usize = 1 << 15;

/// The bits of a mask, from the lowest (table 6-22)
const SPEAKERS: [Channels; 25] = {
    use Channels as C;
    [
        C::FRONT_CENTER,
        C::FRONT_LEFT,
        C::FRONT_RIGHT,
        C::SIDE_LEFT,
        C::SIDE_RIGHT,
        C::LFE,
        C::BACK_CENTER,
        C::BACK_LEFT,
        C::BACK_RIGHT,
        C::SIDE_LEFT,
        C::SIDE_RIGHT,
        C::FRONT_LEFT_OF_CENTER,
        C::FRONT_RIGHT_OF_CENTER,
        C::TOP_FRONT_LEFT,
        C::TOP_FRONT_CENTER,
        C::TOP_FRONT_RIGHT,
        C::LFE2,
        C::WIDE_LEFT,
        C::WIDE_RIGHT,
        C::TOP_CENTER,
        C::TOP_SIDE_LEFT,
        C::TOP_SIDE_RIGHT,
        C::TOP_BACK_CENTER,
        C::TOP_BACK_LEFT,
        C::TOP_BACK_RIGHT,
    ]
};

/// Bytes of the frame at the start of `data`
pub(super) fn frame_size(data: &[u8]) -> Result<usize> {
    let mut b = BitReader::new(data);
    if b.read(32)? != SYNC {
        return Err(Error::Invalid("no sync word"));
    }
    b.skip(4 + 8)?;
    let bits = b.read(5)? + 1;
    Ok(b.read(bits)? as usize + 1)
}

/// Table 8-1
struct Header {
    size: usize,
    sets: usize,
    segments: usize,
    /// Samples of each segment in the first set
    samples: usize,
    size_bits: u32,
    checksums: u32,
    split: bool,
    mask_bits: u32,
    fixed_low_bits: u32,
}

impl Header {
    fn parse(data: &[u8]) -> Result<Self> {
        let mut b = BitReader::new(data);
        b.skip(32 + 4)?;
        let size = b.read(8)? as usize + 1;
        if size < 12 || super::crc16(data.get(4..size).ok_or(Error::Truncated)?) != 0 {
            return Err(Error::Checksum);
        }
        let bits = b.read(5)? + 1;
        b.skip(bits as usize)?;
        let sets = b.read(4)? as usize + 1;
        let segments = 1 << b.read(4)?;
        let samples = 1 << b.read(4)?;
        let size_bits = b.read(5)? + 1;
        let checksums = b.read(2)?;
        let split = b.flag()?;
        let mask_bits = b.read(5)? + 1;
        let fixed_low_bits = if split { b.read(4)? } else { 0 };
        if segments * samples > LONGEST_FRAME {
            return Err(Error::Invalid("samples in a frame"));
        }
        Ok(Self { size, sets, segments, samples, size_bits, checksums, split, mask_bits, fixed_low_bits })
    }
}

/// How the residuals of a channel, or of all of them, are coded in a segment
#[derive(Clone, Copy, Default)]
struct Code {
    rice: bool,
    /// Bits of the samples that are apart, or 0 if there is none
    apart: u32,
    first_bits: u32,
    bits: u32,
}

/// The channels that are coded together (table 8-4)
struct Set {
    size: usize,
    channels: usize,
    /// Which ones are without the core
    whole: u32,
    resolution: u32,
    rate: u32,
    bands: usize,
    positions: Vec<Channels>,
    primary: bool,
    hierarchical: bool,
    active: bool,
    /// The set was mixed into the ones before: for each of their channels, by how much it was lowered, and then how
    /// much of each channel of this one it has
    downmix: Option<Vec<(i32, Vec<i32>)>>,
    order: Option<Vec<usize>>,
    pairs: Vec<i64>,
    adaptive: Vec<usize>,
    fixed: Vec<usize>,
    reflection: Vec<Vec<i32>>,
    low_size: usize,
    code_bits: u32,
    low_bits: Vec<u32>,
    removed_bits: Vec<u32>,
    /// Samples in a segment
    samples: usize,
    /// Whether all the channels share a code, and the ones of the last segment
    together: bool,
    codes: Vec<Code>,
    pcm: Vec<Vec<i32>>,
    /// The samples with the ones of the sets after it that were mixed in, which is how they went into the ones before
    with_others: Vec<Vec<i32>>,
    low: Vec<Vec<i32>>,
}

/// 0, -1, 1, -2, 2...
fn signed(code: u32) -> i32 {
    (code >> 1) as i32 ^ -((code & 1) as i32)
}

impl Set {
    fn parse(h: &Header, data: &[u8], speakers: bool, before: &[Set]) -> Result<Self> {
        let mut b = BitReader::new(data);
        let size = b.read(10)? as usize + 1;
        if size < 8 || super::crc16(data.get(..size).ok_or(Error::Truncated)?) != 0 {
            return Err(Error::Checksum);
        }
        let mut b = BitReader::new(&data[..size - 2]);
        b.skip(10)?;
        let channels = b.read(4)? as usize + 1;
        let whole = b.read(channels as u32)?;
        let resolution = b.read(5)? + 1;
        let width = b.read(5)? + 1;
        let rate = [
            8_000, 16_000, 32_000, 64_000, 128_000, 22_050, 44_100, 88_200, 176_400, 352_800, 12_000, 24_000, 48_000,
            96_000, 192_000, 384_000,
        ][b.read(4)? as usize];
        b.skip(2)?;
        let replacement = b.read(2)? != 0;
        let active = !replacement || b.flag()?;

        let (mut primary, mut hierarchical, mut downmix) = (true, true, None);
        let mut positions = Vec::new();
        if speakers {
            primary = b.flag()?;
            let has_downmix = b.flag()?;
            let embedded = has_downmix && b.flag()?;
            let kind = if has_downmix && primary { b.read(3)? } else { 0 };
            hierarchical = b.flag()?;
            if has_downmix {
                let into = if primary {
                    *[1, 2, 2, 3, 3, 4, 4].get(kind as usize).ok_or(Error::Invalid("downmix"))?
                } else {
                    before.iter().filter(|s| s.primary || hierarchical).map(|s| s.channels).sum()
                };
                // The ones of a primary set are for whoever wants fewer channels, and have no scale
                let each = if primary { channels } else { channels + 1 };
                let codes = (0..into * each).map(|_| b.read(9)).collect::<Result<Vec<_>>>()?;
                if embedded && !primary && !replacement {
                    downmix = Some(codes.chunks_exact(channels + 1).map(downmix_row).collect::<Result<_>>()?);
                }
            }
            if b.flag()? {
                let mask = b.read(h.mask_bits)?;
                positions = (0..32).filter(|i| mask >> i & 1 != 0).filter_map(|i| SPEAKERS.get(i).copied()).collect();
            } else {
                b.skip(25 * channels)?;
            }
        } else if b.flag()? {
            let bits = 6 + 2 * b.read(3)?;
            for _ in 0..b.read(2)? + 1 {
                let used = b.read(channels as u32)?.count_ones();
                let count = b.read(6)? as usize + 1;
                let masked = b.flag()?;
                b.skip(if masked { h.mask_bits as usize } else { 0 })?;
                b.skip(count * (if masked { 0 } else { 25 } + (used * bits) as usize))?;
            }
        }
        let bands = match rate {
            0..=96_000 => 1,
            96_001..=192_000 => 1 + b.read(1)? as usize,
            _ => 2 + 2 * b.read(1)? as usize,
        };

        // What follows is of the first band. The ones of the others are not read
        let decorrelated = b.flag()?;
        let mut order = None;
        let mut pairs = vec![0; channels / 2];
        if decorrelated {
            let bits = usize::BITS - (channels - 1).leading_zeros();
            let list = (0..channels).map(|_| Ok(b.read(bits)? as usize)).collect::<Result<Vec<_>>>()?;
            let mut seen = list.clone();
            seen.sort_unstable();
            if seen.iter().enumerate().any(|(i, c)| i != *c) {
                return Err(Error::Invalid("order of the channels"));
            }
            order = Some(list);
            for pair in &mut pairs {
                if b.flag()? {
                    *pair = signed(b.read(7)?) as i64;
                }
            }
        }
        let adaptive = (0..channels).map(|_| Ok(b.read(4)? as usize)).collect::<Result<Vec<_>>>()?;
        let mut fixed = vec![0; channels];
        for (fixed, adaptive) in fixed.iter_mut().zip(&adaptive) {
            if *adaptive == 0 {
                *fixed = b.read(2)? as usize;
            }
        }
        let mut reflection = Vec::with_capacity(channels);
        for order in &adaptive {
            reflection.push((0..*order).map(|_| Ok(signed(b.read(8)?))).collect::<Result<Vec<_>>>()?);
        }
        let low_size = if h.split { b.read(h.size_bits)? as usize } else { 0 };
        let mut code_bits = match width {
            17.. => 5,
            9.. => 4,
            _ => 3,
        };
        if h.sets > 1 && code_bits < 5 {
            code_bits += 1;
        }
        let each = |b: &mut BitReader<'_>| match h.split {
            true => (0..channels).map(|_| b.read(4)).collect::<Result<Vec<_>>>(),
            false => Ok(vec![0; channels]),
        };
        let low_bits = each(&mut b)?;
        let removed_bits = each(&mut b)?;

        // Every set has the same time in a segment
        let samples = match before.first() {
            Some(first) => {
                let (of, to) = (first.rate as usize * bands, h.samples * rate as usize * first.bands);
                if to % of != 0 || to / of * h.segments > LONGEST_FRAME {
                    return Err(Error::Invalid("sample rate of a set"));
                }
                to / of
            }
            None => h.samples,
        };
        if resolution > 24 || width < resolution {
            return Err(Error::Unsupported("DTS-HD with more than 24 bits"));
        }
        Ok(Self {
            size,
            channels,
            whole,
            resolution,
            rate,
            bands,
            positions,
            primary,
            hierarchical,
            active,
            downmix,
            order,
            pairs,
            adaptive,
            fixed,
            reflection,
            low_size,
            code_bits,
            low_bits,
            removed_bits,
            samples,
            together: false,
            codes: Vec::new(),
            pcm: vec![Vec::with_capacity(samples * h.segments); channels],
            with_others: Vec::new(),
            low: vec![Vec::new(); channels],
        })
    }

    /// How this set was mixed into a channel of `to`, which goes after the ones of `before`. A set goes into all the
    /// ones before it if it is hierarchical, and only into the primary ones if it is not
    fn row(&self, before: &[Set], to: &Set, channel: usize) -> Option<&(i32, Vec<i32>)> {
        let has = |s: &Set| self.hierarchical || s.primary;
        let first: usize = before.iter().filter(|s| has(s)).map(|s| s.channels).sum();
        self.downmix.as_ref().filter(|_| has(to))?.get(first + channel)
    }

    /// The residuals of a segment (8.5.2)
    fn segment(&mut self, h: &Header, data: &[u8], first: bool) -> Result<()> {
        let mut b = BitReader::new(data);
        if first || !b.flag()? {
            self.together = b.flag()?;
            let count = if self.together { 1 } else { self.channels };
            self.codes = vec![Code::default(); count];
            for code in &mut self.codes {
                code.rice = b.flag()?;
                if !self.together && code.rice && b.flag()? {
                    code.apart = b.read(self.code_bits)? + 1;
                }
            }
            for code in &mut self.codes {
                // A plain code of one bit is never used, and the numbers after it are moved
                let plain = |bits: u32| if !code.rice && bits > 0 { bits + 1 } else { bits };
                if first {
                    code.first_bits = plain(b.read(self.code_bits)?);
                }
                code.bits = plain(b.read(self.code_bits)?);
            }
        }
        let highest = self.adaptive.iter().copied().max().unwrap_or(0);
        for (c, pcm) in self.pcm.iter_mut().enumerate() {
            let code = self.codes[if self.together { 0 } else { c }];
            // The first samples of the frame have nothing before them to be predicted from, so they are larger
            let apart = match (first, self.together) {
                (false, _) => 0,
                (true, true) => highest,
                (true, false) => self.adaptive[c],
            };
            let apart = apart.min(self.samples);
            let mut one = |bits: u32| {
                let high = if code.rice { b.zeros()? } else { 0 };
                let low = b.read(bits)?;
                let all = (high as u64) << bits | low as u64;
                u32::try_from(all).map(signed).map_err(|_| Error::Invalid("residual"))
            };
            for _ in 0..apart {
                pcm.push(one(code.first_bits)?);
            }
            if code.apart == 0 {
                for _ in apart..self.samples {
                    pcm.push(one(code.bits)?);
                }
            } else {
                let from = pcm.len();
                pcm.resize(from + self.samples - apart, 0);
                let bits = self.samples.trailing_zeros();
                for _ in 0..b.read(bits)? {
                    *pcm.get_mut(from + b.read(bits)? as usize).ok_or(Error::Invalid("residual"))? = 1;
                }
                for sample in &mut pcm[from..] {
                    *sample = if *sample == 1 {
                        signed(b.read(code.apart)?)
                    } else {
                        let high = b.zeros()?;
                        let all = (high as u64) << code.bits | b.read(code.bits)? as u64;
                        signed(u32::try_from(all).map_err(|_| Error::Invalid("residual"))?)
                    };
                }
            }
        }
        if self.low_size > 0 {
            let end = data.len().checked_sub(if h.checksums > 1 { 2 } else { 0 });
            let start = end.and_then(|end| end.checked_sub(self.low_size)).ok_or(Error::Truncated)?;
            let mut b = BitReader::new(&data[start..]);
            for (low, bits) in self.low.iter_mut().zip(&self.low_bits) {
                for _ in 0..self.samples {
                    low.push(b.read(*bits)? as i32);
                }
            }
        }
        Ok(())
    }

    /// From the residuals to the samples (8.5.3 to 8.6.1)
    fn finish(&mut self, h: &Header) {
        for (c, pcm) in self.pcm.iter_mut().enumerate() {
            for _ in 0..self.fixed[c] {
                let mut last = 0i32;
                for x in pcm.iter_mut() {
                    last = last.wrapping_add(*x);
                    *x = last;
                }
            }
            let order = self.adaptive[c];
            if order > 0 {
                let coefficients = prediction(&self.reflection[c]);
                for n in order..pcm.len() {
                    let sum: i64 = pcm[n - order..n].iter().rev().zip(&coefficients).map(|(x, k)| *x as i64 * k).sum();
                    let guess = ((sum + (1 << 15)) >> 16).clamp(-(1 << 23), (1 << 23) - 1) as i32;
                    pcm[n] = pcm[n].wrapping_sub(guess);
                }
            }
        }
        for (two, k) in self.pcm.chunks_exact_mut(2).zip(&self.pairs) {
            let (a, b) = two.split_at_mut(1);
            if *k != 0 {
                for (a, b) in a[0].iter().zip(&mut b[0]) {
                    *b = b.wrapping_add(((k * *a as i64 + (1 << 2)) >> 3) as i32);
                }
            }
        }
        if let Some(order) = &self.order {
            let mut to = vec![Vec::new(); self.channels];
            for (pcm, c) in self.pcm.drain(..).zip(order) {
                to[*c] = pcm;
            }
            self.pcm = to;
        }
        for (c, (pcm, low)) in self.pcm.iter_mut().zip(&self.low).enumerate() {
            let (bits, removed) = (self.low_bits[c], self.removed_bits[c]);
            let shift = match h.fixed_low_bits {
                0 => bits - (removed > 0 && bits > 0) as u32 + removed,
                bits => bits,
            };
            if shift > 0 {
                for (n, x) in pcm.iter_mut().enumerate() {
                    *x = (*x << shift).wrapping_add(low.get(n).map_or(0, |low| low << removed));
                }
            }
        }
    }
}

/// How much a channel was lowered, and how much of others it has (C.9): what undoes both
fn downmix_row(codes: &[u32]) -> Result<(i32, Vec<i32>)> {
    let index = |code: u32| (code & 0xff) as usize;
    let sign = |code: u32| if code & 0x100 != 0 { 1 } else { -1 };
    let scale = index(codes[0]).checked_sub(41).and_then(|i| INVERSE_DOWNMIX.get(i));
    // C.9 gives it a sign too, but there are files with a negative one that are only right without it
    let scale = *scale.ok_or(Error::Invalid("downmix"))? as i32;
    let row = codes[1..].iter().map(|code| {
        let value = match index(*code) {
            0 => 0,
            i => *DOWNMIX.get(i - 1).ok_or(Error::Invalid("downmix"))? as i32 * sign(*code),
        };
        Ok(((scale as i64 * value as i64 + (1 << 15)) >> 16) as i32)
    });
    Ok((scale, row.collect::<Result<_>>()?))
}

/// From the reflection coefficients to the ones of the predictor, the first one for the sample just before (8.5.4)
pub(super) fn prediction(reflection: &[i32]) -> Vec<i64> {
    let mut c: Vec<i64> = Vec::with_capacity(reflection.len());
    for index in reflection {
        let r = REFLECTION[index.unsigned_abs() as usize] as i64 * index.signum() as i64;
        let last = c.clone();
        for (m, c) in c.iter_mut().enumerate() {
            *c += (r * last[last.len() - 1 - m] + (1 << 15)) >> 16;
        }
        c.push(r);
    }
    c
}

/// A decoded frame: the samples of each channel, as whole numbers
pub(super) struct Decoded {
    pub rate: u32,
    pub resolution: u32,
    /// The samples are the original ones
    pub exact: bool,
    pub channels: Vec<(Channels, Vec<i32>)>,
}

/// Decodes a frame. `core` gives the samples of a channel of the core in 24 bits.
///
/// Over a core it is not exact, but it is much nearer than the core alone: the difference is from the core that the
/// encoder has, whose whole-number arithmetic (and the filter of its LFE) is not in the standard.
pub(super) fn decode<'a>(
    data: &[u8],
    speakers: bool,
    core_rate: Option<u32>,
    core: impl Fn(Channels) -> Option<&'a [i32]>,
) -> Result<Decoded> {
    let h = Header::parse(data)?;
    let mut at = h.size;
    let mut sets = Vec::with_capacity(h.sets);
    for _ in 0..h.sets {
        let set = Set::parse(&h, data.get(at..).ok_or(Error::Truncated)?, speakers, &sets)?;
        at += set.size;
        sets.push(set);
    }

    // The sizes of everything (8.4.2)
    let table = data.get(at..).ok_or(Error::Truncated)?;
    let mut b = BitReader::new(table);
    let bands = sets.iter().map(|s| s.bands).max().unwrap_or(1);
    let mut sizes = Vec::with_capacity(h.segments * h.sets);
    for band in 0..bands {
        for _ in 0..h.segments {
            for set in &sets {
                if set.bands > band {
                    let size = b.read(h.size_bits)? as usize + 1;
                    if band == 0 {
                        sizes.push(size);
                    }
                }
            }
        }
    }
    let table_size = (table.len() * 8 - b.left()).div_ceil(8) + 2;
    if super::crc16(table.get(..table_size).ok_or(Error::Truncated)?) != 0 {
        return Err(Error::Checksum);
    }
    at += table_size;
    let mut sizes = sizes.into_iter();
    for segment in 0..h.segments {
        for (set, size) in sets.iter_mut().zip(&mut sizes) {
            if set.active {
                set.segment(&h, data.get(at..at + size).ok_or(Error::Truncated)?, segment == 0)?;
            }
            at += size;
        }
    }
    sets.retain(|s| s.active);
    let first = sets.first().ok_or(Error::Invalid("no channels"))?;
    let (rate, resolution) = (first.rate, first.resolution);
    let mut exact = rate <= 96_000;
    if sets.iter().any(|s| s.rate != rate || s.resolution != resolution) {
        return Err(Error::Unsupported("DTS-HD whose channels are not alike"));
    }
    // Only the band of the lowest frequencies, as 8.2.5 allows
    let rate = rate / rate.div_ceil(96_000).next_power_of_two();
    if core_rate.is_some_and(|core| core != rate) {
        return Err(Error::Unsupported("DTS-HD with a higher sample rate than its core"));
    }

    for set in &mut sets {
        set.finish(&h);
        if set.positions.len() != set.channels {
            set.positions = default_positions(set.channels).ok_or(Error::Unsupported("where the speakers are"))?;
        }
    }
    // From the last set to the first, because each one can have the ones after it mixed in (8.6.2)
    for i in (0..sets.len()).rev() {
        let (these, after) = sets.split_at_mut(i + 1);
        let (before, set) = these.split_at_mut(i);
        let set = &mut set[0];
        let mut inside = Vec::with_capacity(set.channels);
        for c in 0..set.channels {
            let rows = after.iter().filter_map(|from| Some((from, from.row(before, set, c)?)));
            let mut all = vec![0i32; set.pcm[c].len()];
            let (mut lowered, mut mixed) = (Vec::new(), false);
            for (from, (scale, row)) in rows {
                lowered.push(*scale as i64);
                mixed |= row.iter().any(|k| *k != 0);
                for (n, x) in all.iter_mut().enumerate() {
                    let sum: i64 = row.iter().zip(&from.with_others).map(|(k, from)| *k as i64 * from[n] as i64).sum();
                    *x = x.wrapping_add(((sum + (1 << 14)) >> 15) as i32);
                }
            }
            if set.whole >> c & 1 == 0 {
                exact = false;
                let core = core(set.positions[c]).filter(|core| core.len() == all.len());
                let core = core.ok_or(Error::Unsupported("DTS-HD over this core"))?;
                let shift = 24 - set.resolution;
                let highest = (1 << (set.resolution - 1)) - 1;
                for ((x, core), others) in set.pcm[c].iter_mut().zip(core).zip(&all) {
                    let mut core = *core as i64;
                    for scale in &lowered {
                        core = ((core * scale + (1 << 15)) >> 16).clamp(-(1 << 32), 1 << 32);
                    }
                    core = (core + (1 << shift >> 1)) >> shift;
                    // Where nothing else is inside, what the core has over the full scale is cut
                    if !mixed {
                        core = core.clamp(-highest - 1, highest);
                    }
                    *x = x.wrapping_add(core as i32).wrapping_sub(*others);
                }
            } else {
                set.pcm[c].iter_mut().zip(&all).for_each(|(x, others)| *x = x.wrapping_sub(*others));
            }
            inside.push(all);
        }
        if set.downmix.is_some() {
            let add =
                |(pcm, others): (&Vec<i32>, Vec<i32>)| pcm.iter().zip(others).map(|(x, o)| x.wrapping_add(o)).collect();
            set.with_others = set.pcm.iter().zip(inside).map(add).collect();
        }
    }

    let mut channels: Vec<(Channels, Vec<i32>)> = Vec::new();
    for set in sets {
        for (position, pcm) in set.positions.into_iter().zip(set.pcm) {
            // With two pairs of surrounds, the one that the core has is the one at the back
            let position = match position {
                Channels::SIDE_LEFT if channels.iter().any(|c| c.0 == position) => Channels::BACK_LEFT,
                Channels::SIDE_RIGHT if channels.iter().any(|c| c.0 == position) => Channels::BACK_RIGHT,
                _ => position,
            };
            if channels.iter().any(|c| c.0 == position) {
                return Err(Error::Invalid("two channels in the same place"));
            }
            channels.push((position, pcm));
        }
    }
    Ok(Decoded { rate, resolution, exact, channels })
}

fn default_positions(channels: usize) -> Option<Vec<Channels>> {
    match channels {
        1 => Some(vec![Channels::FRONT_CENTER]),
        2 => Some(vec![Channels::FRONT_LEFT, Channels::FRONT_RIGHT]),
        _ => None,
    }
}
