// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A frame of the core: its subframes, from the bits to the samples of each channel (5.4.3 to 5.6)

use std::sync::Arc;

use super::filter::{Lfe, Synthesis, SynthesisState};
use super::header::FrameHeader;
use super::tables::*;
use crate::bits::BitReader;
use crate::{Error, Result};

/// The two tables that D.10 of the standard describes, and leaves out because of their size.
///
/// Almost every file that DTS itself made needs the first one, so without them [`Decoder`](super::Decoder) can only
/// play some. This library does not have them; whoever has them can give them with
/// [`Decoder::set_codebooks`](super::Decoder::set_codebooks).
#[derive(Clone, PartialEq, Eq)]
pub struct Codebooks {
    /// D.10.1: 4 coefficients for each of 4096 vectors, in 2^-13
    prediction: Vec<[i16; 4]>,
    /// D.10.2: 32 samples for each of 1024 vectors, in 2^-4
    high_bands: Vec<[i8; 32]>,
}

impl Codebooks {
    /// How many bytes [`from_bytes`](Self::from_bytes) needs
    pub const SIZE: usize = 4096 * 4 * 2 + 1024 * 32;

    /// First the table of D.10.1, in 16 bits with the low byte first, and then the one of D.10.2, in 8 bits. `None`
    /// if there are not exactly [`SIZE`](Self::SIZE) bytes, or if it does not start with the only number of them that
    /// the standard gives, 9928
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() != Self::SIZE || !data.starts_with(&9928i16.to_le_bytes()) {
            return None;
        }
        let (first, second) = data.split_at(4096 * 4 * 2);
        let vector = |v: &[u8]| std::array::from_fn(|i| i16::from_le_bytes([v[2 * i], v[2 * i + 1]]));
        Some(Self {
            prediction: first.chunks_exact(8).map(vector).collect(),
            high_bands: second.chunks_exact(32).map(|v| std::array::from_fn(|i| v[i] as i8)).collect(),
        })
    }
}

impl std::fmt::Debug for Codebooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Codebooks")
    }
}

/// The most channels of the core, without the LFE
const FULL: usize = 5;

/// How each channel is coded in the whole frame (table 5-21)
#[derive(Clone, Copy, Default)]
struct Coding {
    /// Active sub-bands, and the first one of the ones coded with vectors
    active: usize,
    vectors_from: usize,
    /// The channel the highest sub-bands are copied from, counting from 1
    joint: usize,
    transition_book: usize,
    scale_book: usize,
    allocation_book: usize,
    /// For each of the first ten quantizers
    book: [usize; 10],
    adjustment: [f32; 10],
}

/// What is known of a channel in a subframe
struct Channel {
    coding: Coding,
    predicted: [bool; 32],
    /// The coefficients of the sub-bands with prediction
    prediction: [[f32; 4]; 32],
    /// The last samples of each sub-band in the subframe before, the newest first
    history: [[f32; 4]; 32],
    allocation: [u8; 32],
    transition: [u8; 32],
    scales: [[f32; 2]; 32],
    joint_scales: [f32; 32],
    /// The samples of each sub-band in the subframe
    bands: [[f32; 32]; 32],
    filter: SynthesisState,
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            coding: Coding::default(),
            predicted: [false; 32],
            prediction: [[0.0; 4]; 32],
            history: [[0.0; 4]; 32],
            allocation: [0; 32],
            transition: [0; 32],
            scales: [[0.0; 2]; 32],
            joint_scales: [0.0; 32],
            bands: [[0.0; 32]; 32],
            filter: SynthesisState::default(),
        }
    }
}

pub(super) struct CoreDecoder {
    pub codebooks: Option<Arc<Codebooks>>,
    synthesis: Synthesis,
    channels: [Channel; FULL],
    lfe: Lfe,
    lfe_samples: Vec<f32>,
    pcm: Vec<Vec<f32>>,
    /// The channels of the last frame: with others, what is kept is of something else
    last: Option<(crate::Channels, u32)>,
}

impl CoreDecoder {
    pub fn new() -> Self {
        Self {
            codebooks: None,
            synthesis: Synthesis::new(),
            channels: Default::default(),
            lfe: Lfe::default(),
            lfe_samples: Vec::new(),
            pcm: vec![Vec::new(); FULL + 1],
            last: None,
        }
    }

    pub fn reset(&mut self) {
        self.channels = Default::default();
        self.lfe = Lfe::default();
        self.last = None;
    }

    /// The samples of each channel, in the order they are coded and the LFE last. `range` is how much of the dynamic
    /// range control to apply
    pub fn decode(&mut self, h: &FrameHeader, data: &[u8], range: f32) -> Result<&[Vec<f32>]> {
        if self.last != Some((h.channels, h.sample_rate)) {
            self.reset();
        }
        self.last = None;
        if !h.keeps_history {
            self.channels.iter_mut().for_each(|c| c.history = [[0.0; 4]; 32]);
        }
        self.pcm.iter_mut().for_each(Vec::clear);
        let mut b = BitReader::new(data);
        b.skip(h.bits())?;
        let subframes = self.coding(h, &mut b)?;
        let count = h.positions.len();
        for _ in 0..subframes {
            let (samples, gain) = self.subframe(h, &mut b, range)?;
            if self.pcm[0].len() + samples * 32 > h.frames {
                return Err(Error::Invalid("more samples than the header says"));
            }
            for (channel, pcm) in self.channels[..count].iter_mut().zip(&mut self.pcm) {
                let before = pcm.len();
                for i in 0..samples {
                    let slot = std::array::from_fn(|band| channel.bands[band][i]);
                    self.synthesis.run(&slot, h.perfect, &mut channel.filter, pcm);
                }
                pcm[before..].iter_mut().for_each(|x| *x *= gain * FULL_SCALE);
            }
            if h.lfe > 0 {
                let pcm = &mut self.pcm[count];
                let before = pcm.len();
                for sample in &self.lfe_samples {
                    self.lfe.run(*sample, h.lfe, pcm);
                }
                pcm[before..].iter_mut().for_each(|x| *x *= gain * LFE_FULL_SCALE);
            }
        }
        if self.pcm[0].len() != h.frames {
            return Err(Error::Invalid("fewer samples than the header says"));
        }
        self.last = Some((h.channels, h.sample_rate));
        Ok(&self.pcm[..count + (h.lfe > 0) as usize])
    }

    /// Table 5-21. Gives how many subframes there are
    fn coding(&mut self, h: &FrameHeader, b: &mut BitReader<'_>) -> Result<usize> {
        let subframes = b.read(4)? as usize + 1;
        if b.read(3)? as usize + 1 != h.positions.len() {
            return Err(Error::Invalid("number of channels"));
        }
        let mut all = [Coding::default(); FULL];
        let all = &mut all[..h.positions.len()];
        for c in all.iter_mut() {
            c.active = b.read(5)? as usize + 2;
        }
        for c in all.iter_mut() {
            c.vectors_from = b.read(5)? as usize + 1;
        }
        for c in all.iter_mut() {
            c.joint = b.read(3)? as usize;
        }
        for c in all.iter_mut() {
            c.transition_book = b.read(2)? as usize;
        }
        for c in all.iter_mut() {
            c.scale_book = b.read(3)? as usize;
        }
        for c in all.iter_mut() {
            c.allocation_book = b.read(3)? as usize;
        }
        for quantizer in 0..10 {
            for c in all.iter_mut() {
                c.book[quantizer] = b.read([1, 2, 2, 2, 2, 3, 3, 3, 3, 3][quantizer])? as usize;
            }
        }
        for (quantizer, books) in SAMPLE_BOOKS.iter().enumerate() {
            for c in all.iter_mut() {
                // Only a code book has it
                let has = c.book[quantizer] < books.len();
                c.adjustment[quantizer] = if has { [1.0, 1.125, 1.25, 1.4375][b.read(2)? as usize] } else { 1.0 };
            }
        }
        if h.crc {
            b.skip(16)?;
        }
        for (i, c) in all.iter().enumerate() {
            if c.active > 32 || c.scale_book == 7 || c.allocation_book == 7 || c.joint > all.len() || c.joint == i + 1 {
                return Err(Error::Invalid("audio header"));
            }
        }
        for (channel, coding) in self.channels.iter_mut().zip(all.iter()) {
            channel.coding = *coding;
            channel.coding.vectors_from = coding.vectors_from.min(coding.active);
        }
        Ok(subframes)
    }

    /// Reads a subframe, and leaves the samples of the sub-bands ready for the filter. Gives how many there are in
    /// each one, and the gain of the dynamic range control
    fn subframe(&mut self, h: &FrameHeader, b: &mut BitReader<'_>, range: f32) -> Result<(usize, f32)> {
        let count = h.positions.len();
        let parts = b.read(2)? as usize + 1;
        if b.read(3)? != 0 {
            return Err(Error::Unsupported("a last frame with a part of a block"));
        }
        let gain = self.side_information(h, b, parts, range)?;
        let channels = &mut self.channels[..count];

        // Table 5-29. Without the table of the vectors, the highest sub-bands are silent
        for c in channels.iter_mut() {
            c.bands = [[0.0; 32]; 32];
            for band in c.coding.vectors_from..c.coding.active {
                let index = b.read(10)? as usize;
                if let Some(books) = &self.codebooks {
                    let scale = c.scales[band][0] / 16.0;
                    for (x, v) in c.bands[band][..8 * parts].iter_mut().zip(books.high_bands[index]) {
                        *x = v as f32 * scale;
                    }
                }
            }
        }
        self.lfe_samples.clear();
        if h.lfe > 0 {
            for _ in 0..2 * h.lfe as usize * parts {
                self.lfe_samples.push(b.signed(8)? as f32);
            }
            let scale = SCALE_7_BITS.get(b.read(8)? as usize).ok_or(Error::Invalid("LFE scale"))?;
            self.lfe_samples.iter_mut().for_each(|s| *s *= *scale as f32 * 0.035);
        }
        let steps = if h.lossless_steps { &LOSSLESS_STEP } else { &LOSSY_STEP };
        for part in 0..parts {
            for c in channels.iter_mut() {
                c.samples(b, part, parts, steps)?;
            }
            if (part == parts - 1 || h.check_each) && b.read(16)? != 0xffff {
                return Err(Error::Invalid("the check word is missing"));
            }
        }
        for c in channels.iter_mut() {
            for (history, x) in c.history.iter_mut().zip(&c.bands) {
                *history = std::array::from_fn(|i| x[8 * parts - 1 - i]);
            }
        }
        joint_and_differences(h, channels);
        Ok((parts * 8, gain))
    }

    /// Table 5-28
    fn side_information(&mut self, h: &FrameHeader, b: &mut BitReader<'_>, parts: usize, range: f32) -> Result<f32> {
        let channels = &mut self.channels[..h.positions.len()];
        for c in channels.iter_mut() {
            c.predicted = [false; 32];
            for p in &mut c.predicted[..c.coding.active] {
                *p = b.flag()?;
            }
        }
        for c in channels.iter_mut() {
            for band in (0..32).filter(|band| c.predicted[*band]) {
                let books = self.codebooks.as_ref();
                let books = books.ok_or(Error::Unsupported("DTS with prediction, without the tables of D.10"))?;
                let vector = books.prediction[b.read(12)? as usize];
                c.prediction[band] = vector.map(|x| x as f32 / (1 << 13) as f32);
            }
        }
        for c in channels.iter_mut() {
            c.allocation = [0; 32];
            for a in &mut c.allocation[..c.coding.vectors_from] {
                *a = match c.coding.allocation_book {
                    5 => b.read(4)? as u8,
                    6 => b.read(5)? as u8,
                    book => level(b, ALLOCATION_BOOKS[book])? as u8,
                };
                if *a > 26 {
                    return Err(Error::Invalid("quantizer"));
                }
            }
        }
        for c in channels.iter_mut() {
            c.transition = [0; 32];
            if parts > 1 {
                for band in 0..c.coding.vectors_from {
                    if c.allocation[band] > 0 {
                        c.transition[band] = level(b, TRANSITION_BOOKS[c.coding.transition_book])? as u8;
                    }
                }
            }
        }
        for c in channels.iter_mut() {
            c.scales = [[0.0; 2]; 32];
            let mut last = 0;
            for band in 0..c.coding.active {
                let with_vectors = band >= c.coding.vectors_from;
                if with_vectors || c.allocation[band] > 0 {
                    c.scales[band][0] = scale(b, c.coding.scale_book, &mut last)?;
                    if !with_vectors && c.transition[band] > 0 {
                        c.scales[band][1] = scale(b, c.coding.scale_book, &mut last)?;
                    }
                }
            }
        }
        let mut joint_books = [0; FULL];
        for (c, book) in channels.iter().zip(&mut joint_books) {
            if c.coding.joint > 0 {
                *book = b.read(3)? as usize;
            }
        }
        for i in 0..channels.len() {
            if channels[i].coding.joint > 0 {
                let to = channels[channels[i].coding.joint - 1].coding.active;
                let mut last = 0;
                for band in channels[i].coding.active..to {
                    let index = scale_index(b, joint_books[i], &mut last)? + 64;
                    let scale = usize::try_from(index).ok().and_then(|i| JOINT_SCALE.get(i));
                    channels[i].joint_scales[band] = *scale.ok_or(Error::Invalid("joint scale"))?;
                }
            }
        }
        // Table D.4: steps of 0.25 dB from -31.75 dB
        let mut gain = 1.0;
        if h.dynamic_range {
            gain = 10f32.powf((b.read(8)? as f32 - 127.0) / 4.0 * range / 20.0);
        }
        if h.crc {
            b.skip(16)?;
        }
        Ok(gain)
    }
}

/// What turns the samples into ±1.0: 2^-15.5. The standard calls it `rScale` (C.3.6) and does not give its value;
/// this is the one with which a file sounds as loud as what it was made from
const FULL_SCALE: f32 = std::f32::consts::FRAC_1_SQRT_2 / (1 << 15) as f32;

/// The same for the LFE, whose filter already has the rest
const LFE_FULL_SCALE: f32 = 1.0 / (1 << 23) as f32;

impl Channel {
    /// The eight samples that each sub-band has in a part of the subframe
    fn samples(&mut self, b: &mut BitReader<'_>, part: usize, parts: usize, steps: &[u32; 27]) -> Result<()> {
        for band in 0..self.coding.vectors_from {
            let quantizer = self.allocation[band] as usize;
            if quantizer > 0 {
                self.dequantize(b, band, part, parts, steps)?;
            }
            // Clause C.3.3
            if self.predicted[band] {
                let (x, k) = (&mut self.bands[band], &self.prediction[band]);
                for n in 8 * part..8 * (part + 1) {
                    for (i, k) in k.iter().enumerate() {
                        x[n] += k * if n > i { x[n - i - 1] } else { self.history[band][i - n] };
                    }
                }
            }
        }
        Ok(())
    }

    /// The samples of a sub-band, or the difference from the predicted ones
    fn dequantize(
        &mut self,
        b: &mut BitReader<'_>,
        band: usize,
        part: usize,
        parts: usize,
        steps: &[u32; 27],
    ) -> Result<()> {
        let quantizer = self.allocation[band] as usize;
        let mut levels = [0i32; 8];
        let mut adjustment = 1.0;
        let book = self.coding.book.get(quantizer - 1).copied().unwrap_or(0);
        match SAMPLE_BOOKS.get(quantizer - 1).map(|books| books.get(book)) {
            Some(Some(codes)) => {
                adjustment = self.coding.adjustment[quantizer - 1];
                for l in &mut levels {
                    *l = level(b, codes)? as i32;
                }
            }
            Some(None) if quantizer <= 7 => {
                // Clause C.3.2: four samples together
                let (count, bits) = [(3, 7), (5, 10), (7, 12), (9, 13), (13, 15), (17, 17), (25, 19)][quantizer - 1];
                for four in levels.chunks_exact_mut(4) {
                    let mut code = b.read(bits)? as i32;
                    for l in four {
                        *l = code % count - count / 2;
                        code /= count;
                    }
                    if code != 0 {
                        return Err(Error::Invalid("block code"));
                    }
                }
            }
            _ => {
                for l in &mut levels {
                    *l = b.signed(quantizer as u32 - 3)?;
                }
            }
        }
        // From the part with the transient on, the other scale
        let transition = self.transition[band] as usize;
        let after = transition > 0 && part >= transition.min(parts);
        let scale = self.scales[band][after as usize] * steps[quantizer] as f32 / (1 << 22) as f32 * adjustment;
        for (x, l) in self.bands[band][part * 8..].iter_mut().zip(levels) {
            *x = l as f32 * scale;
        }
        Ok(())
    }
}

/// The level of the next code of a book
fn level(b: &mut BitReader<'_>, book: &Book) -> Result<i8> {
    let next = b.peek16();
    let (_, bits, level) = book[book.partition_point(|(code, ..)| *code <= next) - 1];
    b.skip(bits as usize)?;
    Ok(level)
}

/// The index of a scale factor (table 5-24): the change from the last one with the first five books
fn scale_index(b: &mut BitReader<'_>, book: usize, last: &mut i32) -> Result<i32> {
    *last = match book {
        0..=4 => *last + level(b, SCALE_BOOKS[book])? as i32,
        5 => b.read(6)? as i32,
        6 => b.read(7)? as i32,
        _ => return Err(Error::Invalid("scale book")),
    };
    Ok(*last)
}

fn scale(b: &mut BitReader<'_>, book: usize, last: &mut i32) -> Result<f32> {
    let table: &[u32] = if book == 6 { &SCALE_7_BITS } else { &SCALE_6_BITS };
    let index = usize::try_from(scale_index(b, book, last)?).ok();
    index.and_then(|i| table.get(i)).map(|s| *s as f32).ok_or(Error::Invalid("scale factor"))
}

/// The sub-bands that are copied from another channel (C.3.4), and the pairs with the sum and the difference (C.3.5)
fn joint_and_differences(h: &FrameHeader, channels: &mut [Channel]) {
    for i in 0..channels.len() {
        if channels[i].coding.joint > 0 {
            let source = channels[i].coding.joint - 1;
            for band in channels[i].coding.active..channels[source].coding.active {
                let scale = channels[i].joint_scales[band];
                channels[i].bands[band] = channels[source].bands[band].map(|x| x * scale);
            }
        }
    }
    let mut undo = |left| {
        if let Some(at) = h.positions.iter().position(|p| *p == left) {
            let (l, r) = channels.split_at_mut(at + 1);
            for (l, r) in l[at].bands.iter_mut().flatten().zip(r[0].bands.iter_mut().flatten()) {
                (*l, *r) = (*l + *r, *l - *r);
            }
        }
    };
    if h.front_difference {
        undo(crate::Channels::FRONT_LEFT);
    }
    if h.surround_difference {
        undo(crate::Channels::SIDE_LEFT);
    }
}
