// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! One frame: its blocks, from the bits to the samples of each channel

use super::allocation::{allocate, Delta, Model, Request};
use super::header::{Format, FrameHeader, StreamType};
use super::mantissas::{hybrid, Mantissas};
use super::tables::*;
use super::transform::Transform;
use crate::bits::BitReader;
use crate::{Error, Result};

/// The most full bandwidth channels, and where the LFE and the coupling channel are
const FULL: usize = 5;
const LFE: usize = 5;
const COUPLING: usize = 6;

/// A run of bins with the same coordinate: where each band starts, and where the last one ends
#[derive(Clone, Default)]
struct Bands {
    edges: Vec<u8>,
}

impl Bands {
    /// The sub-bands `from..to`, with the ones marked in `joined` as part of the one before
    fn new(from: usize, to: usize, joined: &[bool], start: impl Fn(usize) -> usize) -> Self {
        let first = (from..to).filter(|s| *s == from || !joined[*s]).map(|s| start(s) as u8);
        Self { edges: first.chain([start(to) as u8]).collect() }
    }
    fn count(&self) -> usize {
        self.edges.len().saturating_sub(1)
    }
    fn iter(&self) -> impl Iterator<Item = (usize, std::ops::Range<usize>)> + '_ {
        self.edges.windows(2).map(|e| e[0] as usize..e[1] as usize).enumerate()
    }
}

/// What is known of a channel in the block that is being read
#[derive(Clone)]
struct Channel {
    exponents: [u8; 256],
    /// How each mantissa is coded: `bap`, or `hebap` with the hybrid transform
    pointers: [u8; 256],
    start: usize,
    end: usize,
    fine_snr: u32,
    fast_gain: usize,
    deltas: Vec<Delta>,
    /// The pointers no longer match the parameters
    stale: bool,
    /// The mantissas of the six blocks, with the hybrid transform
    hybrid: Option<Vec<[f32; 6]>>,
    coefficients: [f32; 256],
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            exponents: [0; 256],
            pointers: [0; 256],
            start: 0,
            end: 0,
            fine_snr: 0,
            fast_gain: 0,
            deltas: Vec::new(),
            stale: true,
            hybrid: None,
            coefficients: [0.0; 256],
        }
    }
}

/// What only the full bandwidth channels have
#[derive(Clone, Default)]
struct Extras {
    two_transforms: bool,
    dither: bool,
    coupled: bool,
    /// Gain of each coupling band
    coupling: Vec<f32>,
    extended: bool,
    /// Gain of each band of the spectral extension, and how much of it is noise and how much is copied
    extension: Vec<f32>,
    noise: Vec<f32>,
    copied: Vec<f32>,
    /// Row of `SPX_ATTENUATION`
    attenuation: Option<usize>,
}

/// The strategy of the blocks of an E-AC-3 frame (`audfrm`, E.1.2.3)
#[derive(Default)]
struct Strategy {
    /// New coupling strategy, and coupling in use
    new_coupling: [bool; 6],
    coupling: [bool; 6],
    /// Exponents of each channel in each block: 0 reuses the ones before
    exponents: [[u8; 6]; 7],
    hybrid: [bool; 7],
    snr: u32,
    block_switch: bool,
    dither: bool,
    model: bool,
    fast_gains: bool,
    deltas: bool,
    skip: bool,
}

/// What the blocks of a frame hand down to the next one
#[derive(Default)]
struct State {
    channels: [Channel; 7],
    extras: [Extras; FULL],
    model: Model,
    coarse_snr: u32,
    leaks: (i32, i32),
    /// Coupling
    coupling: bool,
    enhanced: bool,
    phase_flags_used: bool,
    phase_flags: Vec<bool>,
    coupling_joined: [bool; 18],
    enhanced_joined: [bool; 22],
    coupling_bands: Bands,
    first_leak: bool,
    first_coupling: [bool; FULL],
    rematrix: [bool; 4],
    rematrix_bands: usize,
    /// Spectral extension: the first bin to copy from, and the bands to fill in
    extension: bool,
    extension_joined: [bool; 17],
    extension_from: usize,
    extension_bands: Bands,
    first_extension: [bool; FULL],
    gains: [f32; 2],
}

/// Decodes the frames of one substream. Between frames only the overlap of the transform is kept
pub(super) struct FrameDecoder {
    transform: Transform,
    overlap: Vec<[f32; 256]>,
    /// The channels of the last frame: with others, the overlap is of something else
    last: Option<(u8, bool, usize)>,
    noise: Noise,
    /// 2^-e
    scale: [f32; 32],
}

/// Any random sequence is good (6.3.4). It starts again in each frame, from the frame itself: the same frame always
/// sounds the same, also after a seek
struct Noise(u32);

impl Noise {
    /// Evenly spread between -1 and 1
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 as i32 >> 7) as f32 / (1 << 24) as f32
    }
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self {
            transform: Transform::new(),
            overlap: vec![[0.0; 256]; 6],
            last: None,
            noise: Noise(1),
            scale: std::array::from_fn(|e| (-(e as f32)).exp2()),
        }
    }

    pub fn reset(&mut self) {
        self.overlap.iter_mut().for_each(|o| o.fill(0.0));
        self.last = None;
    }

    /// Decodes a whole frame. The samples of each channel are added to `out`, in the order they are coded and the LFE
    /// last. `range` is how much of the dynamic range control to apply
    pub fn decode(&mut self, h: &FrameHeader, data: &[u8], range: f32, out: &mut [Vec<f32>]) -> Result<()> {
        let layout = (h.acmod, h.lfe, h.sample_rate_code);
        if self.last != Some(layout) {
            self.reset();
        }
        let mut b = BitReader::new(data);
        b.skip(16)?;
        self.noise = Noise(
            data[2..].chunks_exact(2).fold(1, |s: u32, w| {
                (s.rotate_left(5) ^ u16::from_be_bytes([w[0], w[1]]) as u32).wrapping_mul(0x9e37_79b9)
            }) | 1,
        );
        let mut state = State {
            coupling_joined: COUPLING_BANDS,
            enhanced_joined: ENHANCED_BANDS,
            extension_joined: SPX_BANDS,
            first_leak: true,
            first_coupling: [true; FULL],
            first_extension: [true; FULL],
            gains: [1.0; 2],
            ..Default::default()
        };
        state.channels[LFE].end = 7;
        let blocks = h.frames / 256;
        let mut reader =
            Reader { b, h, range, full: h.positions.len() - h.lfe as usize, s: state, strategy: Strategy::default() };
        match h.format {
            Format::Ac3 => reader.skip_ac3_header()?,
            Format::Eac3 => {
                reader.skip_eac3_header()?;
                reader.strategy(blocks)?;
            }
        }
        for block in 0..blocks {
            match h.format {
                Format::Ac3 => reader.ac3_block(block)?,
                Format::Eac3 => reader.eac3_block(block)?,
            }
            reader.coefficients(block, &self.scale, &mut self.noise)?;
            for (i, out) in out.iter_mut().enumerate().take(h.positions.len()) {
                let (channel, two) =
                    if i == reader.full { (LFE, false) } else { (i, reader.s.extras[i].two_transforms) };
                let gain = reader.s.gains[(h.acmod == 0 && i == 1) as usize];
                let x = &mut reader.s.channels[channel].coefficients;
                if gain != 1.0 {
                    x.iter_mut().for_each(|x| *x *= gain);
                }
                self.transform.run(x, two, &mut self.overlap[channel], out);
            }
        }
        self.last = Some(layout);
        Ok(())
    }
}

/// Reads the blocks of a frame
struct Reader<'a> {
    b: BitReader<'a>,
    h: &'a FrameHeader,
    range: f32,
    /// How many full bandwidth channels
    full: usize,
    s: State,
    strategy: Strategy,
}

impl Reader<'_> {
    /// `bsi` of 4.3.2, up to the first block
    fn skip_ac3_header(&mut self) -> Result<()> {
        let (b, acmod) = (&mut self.b, self.h.acmod);
        b.skip(16 + 2 + 6 + 5 + 3 + 3)?;
        b.skip(if acmod & 1 != 0 && acmod != 1 { 2 } else { 0 })?;
        b.skip(if acmod & 4 != 0 { 2 } else { 0 })?;
        b.skip(if acmod == 2 { 2 } else { 0 })?;
        b.skip(1)?; // lfeon
        for _ in 0..if acmod == 0 { 2 } else { 1 } {
            b.skip(5)?; // dialnorm
            skip_if(b, 8)?; // compr
            skip_if(b, 8)?; // langcod
            skip_if(b, 7)?; // mixlevel, roomtyp
        }
        b.skip(2)?; // copyrightb, origbs
        skip_if(b, 14)?; // timecod1, or more information with bsid 6: the length is the same
        skip_if(b, 14)?; // timecod2
        if b.flag()? {
            let bytes = b.read(6)? as usize + 1;
            b.skip(bytes * 8)?;
        }
        Ok(())
    }

    /// `bsi` of E.1.2.2, up to `audfrm`
    fn skip_eac3_header(&mut self) -> Result<()> {
        let (h, b) = (self.h, &mut self.b);
        let (acmod, lfe) = (h.acmod, h.lfe);
        let blocks = h.frames / 256;
        let main = h.stream_type == StreamType::Independent;
        b.skip(2 + 3 + 11 + 2 + 2 + 3 + 1 + 5)?;
        for _ in 0..if acmod == 0 { 2 } else { 1 } {
            b.skip(5)?; // dialnorm
            skip_if(b, 8)?; // compr
        }
        if h.stream_type == StreamType::Dependent {
            skip_if(b, 16)?; // chanmap
        }
        if b.flag()? {
            // How to mix it: mixmdate
            b.skip(if acmod > 2 { 2 } else { 0 })?;
            b.skip(if acmod & 1 != 0 && acmod > 2 { 6 } else { 0 })?;
            b.skip(if acmod & 4 != 0 { 6 } else { 0 })?;
            if lfe {
                skip_if(b, 5)?;
            }
            if main {
                skip_if(b, 6)?; // pgmscl
                if acmod == 0 {
                    skip_if(b, 6)?;
                }
                skip_if(b, 6)?; // extpgmscl
                match b.read(2)? {
                    0 => {}
                    1 => b.skip(5)?,
                    2 => b.skip(12)?,
                    // mixdeflen counts from the field after it to the end of the filling (E.1.3.1.22)
                    _ => {
                        let bytes = b.read(5)? as usize + 2;
                        b.skip(bytes * 8)?;
                    }
                }
                if acmod < 2 {
                    skip_if(b, 14)?; // paninfo
                    if acmod == 0 {
                        skip_if(b, 14)?;
                    }
                }
                if b.flag()? {
                    if blocks == 1 {
                        b.skip(5)?;
                    } else {
                        for _ in 0..blocks {
                            skip_if(b, 5)?;
                        }
                    }
                }
            }
        }
        if b.flag()? {
            // What it is: infomdate
            b.skip(3 + 1 + 1)?;
            b.skip(if acmod == 2 { 4 } else { 0 })?;
            b.skip(if acmod >= 6 { 2 } else { 0 })?;
            for _ in 0..if acmod == 0 { 2 } else { 1 } {
                skip_if(b, 8)?;
            }
            b.skip(1)?; // sourcefscod: there are no halved sample rates here
        }
        if main && blocks != 6 {
            b.skip(1)?; // convsync
        }
        if h.stream_type == StreamType::Converted && (blocks == 6 || b.flag()?) {
            b.skip(6)?; // frmsizecod
        }
        if b.flag()? {
            let bytes = b.read(6)? as usize + 1;
            b.skip(bytes * 8)?;
        }
        Ok(())
    }

    /// `audfrm`
    fn strategy(&mut self, blocks: usize) -> Result<()> {
        let (h, b, s) = (self.h, &mut self.b, &mut self.strategy);
        let (block_exponents, hybrid) = if blocks == 6 { (b.flag()?, b.flag()?) } else { (true, false) };
        s.snr = b.read(2)?;
        let transient = b.flag()?;
        s.block_switch = b.flag()?;
        s.dither = b.flag()?;
        s.model = b.flag()?;
        s.fast_gains = b.flag()?;
        s.deltas = b.flag()?;
        s.skip = b.flag()?;
        let attenuation = b.flag()?;
        if s.snr == 3 {
            return Err(Error::Invalid("SNR offset strategy"));
        }
        if h.acmod > 1 {
            for block in 0..blocks {
                s.new_coupling[block] = block == 0 || b.flag()?;
                s.coupling[block] = if s.new_coupling[block] { b.flag()? } else { s.coupling[block - 1] };
            }
        }
        let coupled = s.coupling.iter().filter(|c| **c).count();
        if block_exponents {
            for block in 0..blocks {
                if s.coupling[block] {
                    s.exponents[COUPLING][block] = b.read(2)? as u8;
                }
                for exponents in &mut s.exponents[..self.full] {
                    exponents[block] = b.read(2)? as u8;
                }
            }
        } else {
            if coupled > 0 {
                s.exponents[COUPLING] = FRAME_EXPONENTS[b.read(5)? as usize];
            }
            for exponents in &mut s.exponents[..self.full] {
                *exponents = FRAME_EXPONENTS[b.read(5)? as usize];
            }
        }
        if h.lfe {
            for exponents in &mut s.exponents[LFE][..blocks] {
                *exponents = b.read(1)? as u8;
            }
        }
        if h.stream_type == StreamType::Independent && (blocks == 6 || b.flag()?) {
            b.skip(5 * self.full)?; // convexpstr
        }
        if hybrid {
            // Only a channel that sends its exponents once can use it (E.2.4.2)
            let once = |channel: usize, also: [bool; 6]| {
                (0..6).filter(|i| s.exponents[channel][*i] != 0 || also[*i]).count() == 1
            };
            if coupled == 6 && once(COUPLING, s.new_coupling) {
                s.hybrid[COUPLING] = b.flag()?;
            }
            for channel in (0..self.full).chain(h.lfe.then_some(LFE)) {
                if once(channel, [false; 6]) {
                    s.hybrid[channel] = b.flag()?;
                }
            }
        }
        if s.snr == 0 {
            self.s.coarse_snr = b.read(6)?;
            let fine = b.read(4)?;
            self.s.channels.iter_mut().for_each(|c| c.fine_snr = fine);
        }
        if transient {
            // Where there is a transient, to cover the noise before it. It is not applied: the audio is complete without it
            for _ in 0..self.full {
                skip_if(b, 18)?;
            }
        }
        if attenuation {
            for extras in &mut self.s.extras[..self.full] {
                extras.attenuation = if b.flag()? { Some(b.read(5)? as usize) } else { None };
            }
        }
        if blocks > 1 && b.flag()? {
            let words = h.frame_size as u32 / 2;
            b.skip((blocks - 1) * (4 + words.next_power_of_two().trailing_zeros() as usize))?;
        }
        Ok(())
    }

    /// The channels that are coded in this frame, without the coupling one
    fn coded(&self) -> impl Iterator<Item = usize> {
        (0..self.full).chain(self.h.lfe.then_some(LFE))
    }

    /// `audblk` of 4.3.3, up to the mantissas
    fn ac3_block(&mut self, block: usize) -> Result<()> {
        let first = block == 0;
        let missing = |what| if first { Err(Error::Invalid(what)) } else { Ok(()) };
        for channel in 0..self.full {
            self.s.extras[channel].two_transforms = self.b.flag()?;
        }
        for channel in 0..self.full {
            self.s.extras[channel].dither = self.b.flag()?;
        }
        self.dynamic_range()?;
        if self.b.flag()? {
            self.s.coupling = self.b.flag()?;
            self.s.extras.iter_mut().for_each(|e| e.coupled = false);
            if self.s.coupling {
                if self.h.acmod < 2 {
                    return Err(Error::Invalid("coupling with no channels for it"));
                }
                for channel in 0..self.full {
                    self.s.extras[channel].coupled = self.b.flag()?;
                }
                self.s.phase_flags_used = self.h.acmod == 2 && self.b.flag()?;
                let from = self.b.read(4)? as usize;
                let to = self.b.read(4)? as usize + 3;
                self.coupling_bands(from, to, true)?;
            }
        } else {
            missing("no coupling strategy")?;
        }
        if self.s.coupling {
            self.coupling_coordinates(false, first)?;
        }
        if self.h.acmod == 2 {
            if self.b.flag()? {
                self.s.rematrix_bands =
                    rematrix_bands(if self.s.coupling { self.s.channels[COUPLING].start } else { 256 });
                self.rematrix_flags()?;
            } else {
                missing("no rematrixing strategy")?;
            }
        }
        let mut exponents = [0u8; 7];
        if self.s.coupling {
            exponents[COUPLING] = self.b.read(2)? as u8;
        }
        for exponents in &mut exponents[..self.full] {
            *exponents = self.b.read(2)? as u8;
        }
        if self.h.lfe {
            exponents[LFE] = self.b.read(1)? as u8;
        }
        self.exponents(exponents, first)?;

        if self.b.flag()? {
            self.read_model()?;
        } else {
            missing("no bit allocation model")?;
        }
        if self.b.flag()? {
            self.s.coarse_snr = self.b.read(6)?;
            for channel in self.s.coupling.then_some(COUPLING).into_iter().chain(self.coded()) {
                let c = &mut self.s.channels[channel];
                c.fine_snr = self.b.read(4)?;
                c.fast_gain = self.b.read(3)? as usize;
            }
            self.all_stale();
        } else {
            missing("no SNR offset")?;
        }
        if self.s.coupling && self.b.flag()? {
            self.read_leaks()?;
        } else if self.s.coupling {
            missing("no coupling leak")?;
        }
        if self.b.flag()? {
            self.deltas()?;
        }
        self.skip_field()
    }

    /// `audblk` of E.1.2.4, up to the mantissas
    fn eac3_block(&mut self, block: usize) -> Result<()> {
        let first = block == 0;
        for channel in 0..self.full {
            self.s.extras[channel].two_transforms = self.strategy.block_switch && self.b.flag()?;
        }
        for channel in 0..self.full {
            self.s.extras[channel].dither = !self.strategy.dither || self.b.flag()?;
        }
        self.dynamic_range()?;
        if first || self.b.flag()? {
            self.extension_strategy()?;
        }
        if self.s.extension {
            self.extension_coordinates()?;
        }
        self.s.coupling = self.strategy.coupling[block];
        if self.strategy.new_coupling[block] {
            self.s.extras.iter_mut().for_each(|e| e.coupled = false);
            if self.s.coupling {
                self.eac3_coupling_strategy()?;
            } else {
                self.s.first_coupling = [true; FULL];
                self.s.first_leak = true;
                self.s.phase_flags_used = false;
                self.s.enhanced = false;
            }
        }
        if self.s.coupling {
            if self.s.enhanced {
                self.enhanced_coordinates()?;
            } else {
                self.coupling_coordinates(true, first)?;
            }
        }
        if self.h.acmod == 2 && (first || self.b.flag()?) {
            let limit = if self.s.coupling {
                self.s.channels[COUPLING].start
            } else if self.s.extension {
                self.s.extension_bands.edges[0] as usize
            } else {
                256
            };
            self.s.rematrix_bands = rematrix_bands(limit);
            self.rematrix_flags()?;
        }
        let exponents = std::array::from_fn(|channel| {
            if channel == COUPLING && !self.s.coupling {
                0
            } else {
                self.strategy.exponents[channel][block]
            }
        });
        self.exponents(exponents, first)?;

        if !self.strategy.model {
            if first {
                self.s.model = Model::new(self.h.sample_rate_code, [2, 1, 1, 2, 7]);
            }
        } else if self.b.flag()? {
            self.read_model()?;
        } else if first {
            return Err(Error::Invalid("no bit allocation model"));
        }
        if self.strategy.snr != 0 && (first || self.b.flag()?) {
            self.s.coarse_snr = self.b.read(6)?;
            if self.strategy.snr == 1 {
                let fine = self.b.read(4)?;
                self.s.channels.iter_mut().for_each(|c| c.fine_snr = fine);
            } else {
                for channel in self.s.coupling.then_some(COUPLING).into_iter().chain(self.coded()) {
                    self.s.channels[channel].fine_snr = self.b.read(4)?;
                }
            }
            self.all_stale();
        }
        let new_gains = self.strategy.fast_gains && self.b.flag()?;
        for channel in self.s.coupling.then_some(COUPLING).into_iter().chain(self.coded()) {
            let gain = if new_gains { self.b.read(3)? as usize } else { 4 };
            let c = &mut self.s.channels[channel];
            c.stale |= c.fast_gain != gain;
            c.fast_gain = gain;
        }
        if self.h.stream_type == StreamType::Independent {
            skip_if(&mut self.b, 10)?; // convsnroffst
        }
        if self.s.coupling && (std::mem::take(&mut self.s.first_leak) || self.b.flag()?) {
            self.read_leaks()?;
        }
        if self.strategy.deltas && self.b.flag()? {
            self.deltas()?;
        }
        if self.strategy.skip {
            self.skip_field()?;
        }
        Ok(())
    }

    fn all_stale(&mut self) {
        self.s.channels.iter_mut().for_each(|c| c.stale = true);
    }

    /// 6.7.2: a gain for the whole block. The one of the block before goes on if there is not a new one
    fn dynamic_range(&mut self) -> Result<()> {
        for programme in 0..if self.h.acmod == 0 { 2 } else { 1 } {
            if self.b.flag()? {
                self.s.gains[programme] = range_gain(self.b.signed(8)?, self.range);
            }
        }
        Ok(())
    }

    /// The coupling channel goes from sub-band `from` to the one before `to`. `sent`: the bands are in the stream
    fn coupling_bands(&mut self, from: usize, to: usize, sent: bool) -> Result<()> {
        if from >= to || to > 18 {
            return Err(Error::Invalid("coupling range"));
        }
        if sent {
            for s in from + 1..to {
                self.s.coupling_joined[s] = self.b.flag()?;
            }
        }
        self.s.coupling_bands = Bands::new(from, to, &self.s.coupling_joined, |s| 37 + 12 * s);
        self.coupling_changed();
        Ok(())
    }

    fn coupling_changed(&mut self) {
        let edges = &self.s.coupling_bands.edges;
        let c = &mut self.s.channels[COUPLING];
        (c.start, c.end, c.stale) = (edges[0] as usize, edges[edges.len() - 1] as usize, true);
    }

    fn eac3_coupling_strategy(&mut self) -> Result<()> {
        self.s.enhanced = self.b.flag()?;
        for channel in 0..self.full {
            self.s.extras[channel].coupled = self.h.acmod == 2 || self.b.flag()?;
        }
        // Where the extension starts is where the coupling ends
        let extension = self.s.extension.then(|| self.s.extension_bands.edges[0] as usize);
        if !self.s.enhanced {
            self.s.phase_flags_used = self.h.acmod == 2 && self.b.flag()?;
            let from = self.b.read(4)? as usize;
            let to = match extension {
                Some(bin) => (bin - 37) / 12,
                None => self.b.read(4)? as usize + 3,
            };
            let sent = self.b.flag()?;
            return self.coupling_bands(from, to, sent);
        }
        self.s.phase_flags_used = false;
        let from = match self.b.read(4)? as usize {
            code @ 0..=2 => code * 2,
            code @ 3..=12 => code + 2,
            code => code * 2 - 10,
        };
        let to = match extension {
            Some(bin) => ENHANCED_START.partition_point(|start| (*start as usize) < bin),
            None => self.b.read(4)? as usize + 7,
        };
        if from >= to {
            return Err(Error::Invalid("coupling range"));
        }
        if self.b.flag()? {
            for s in (from + 1).max(9)..to {
                self.s.enhanced_joined[s] = self.b.flag()?;
            }
        }
        self.s.coupling_bands = Bands::new(from, to, &self.s.enhanced_joined, |s| ENHANCED_START[s] as usize);
        self.coupling_changed();
        Ok(())
    }

    /// 6.4.3. In E-AC-3 the ones that have to be there are not announced
    fn coupling_coordinates(&mut self, eac3: bool, first: bool) -> Result<()> {
        let mut any = false;
        for channel in 0..self.full {
            if !self.s.extras[channel].coupled {
                self.s.first_coupling[channel] = true;
                continue;
            }
            let must = std::mem::take(&mut self.s.first_coupling[channel]);
            if (eac3 && must) || self.b.flag()? {
                any = true;
                let master = self.b.read(2)? * 3;
                let bands = self.s.coupling_bands.count();
                self.s.extras[channel].coupling = (0..bands)
                    .map(|_| {
                        let (exponent, mantissa) = (self.b.read(4)?, self.b.read(4)? as f32);
                        let mantissa = if exponent == 15 { mantissa / 16.0 } else { (mantissa + 16.0) / 32.0 };
                        Ok(mantissa * 8.0 * (-((exponent + master) as f32)).exp2())
                    })
                    .collect::<Result<_>>()?;
            } else if must || first {
                return Err(Error::Invalid("no coupling coordinates"));
            }
        }
        if self.s.phase_flags_used {
            if any {
                self.s.phase_flags =
                    (0..self.s.coupling_bands.count()).map(|_| self.b.flag()).collect::<Result<_>>()?;
            }
        } else {
            self.s.phase_flags.clear();
        }
        Ok(())
    }

    /// E.2.5.5.1
    fn enhanced_coordinates(&mut self) -> Result<()> {
        self.s.phase_flags.clear();
        self.b.skip(1)?;
        let bands = self.s.coupling_bands.count();
        let mut is_first = true;
        for channel in 0..self.full {
            if !self.s.extras[channel].coupled {
                self.s.first_coupling[channel] = true;
                continue;
            }
            let (amplitudes, reserved) = if std::mem::take(&mut self.s.first_coupling[channel]) {
                (true, !is_first)
            } else {
                (self.b.flag()?, !is_first && self.b.flag()?)
            };
            if amplitudes {
                self.s.extras[channel].coupling = (0..bands)
                    .map(|_| {
                        Ok(match self.b.read(5)? as usize {
                            0 => 1.0,
                            31 => 0.0,
                            a => {
                                ENHANCED_AMPLITUDE[(a - 1) % 4 + 1] as f32 / 32.0
                                    * (-((a as f32 - 1.0) / 4.0).floor()).exp2()
                            }
                        })
                    })
                    .collect::<Result<_>>()?;
            }
            if reserved {
                self.b.skip(9 * (bands - 1))?;
            }
            if !is_first {
                self.b.skip(1)?;
            }
            is_first = false;
        }
        Ok(())
    }

    /// E.1.3.3.1 to E.1.3.3.8
    fn extension_strategy(&mut self) -> Result<()> {
        self.s.extension = self.b.flag()?;
        if !self.s.extension {
            self.s.extras.iter_mut().for_each(|e| e.extended = false);
            self.s.first_extension = [true; FULL];
            return Ok(());
        }
        for channel in 0..self.full {
            self.s.extras[channel].extended = self.h.acmod == 1 || self.b.flag()?;
        }
        let start = |s: usize| 25 + 12 * s;
        self.s.extension_from = start(self.b.read(2)? as usize);
        let from = match self.b.read(3)? as usize {
            code @ 0..=5 => code + 2,
            code => code * 2 - 3,
        };
        let to = match self.b.read(3)? as usize {
            code @ 0..=2 => code + 5,
            code => code * 2 + 3,
        };
        if from >= to {
            return Err(Error::Invalid("spectral extension range"));
        }
        if self.b.flag()? {
            for s in from + 1..to {
                self.s.extension_joined[s] = self.b.flag()?;
            }
        }
        self.s.extension_bands = Bands::new(from, to, &self.s.extension_joined, start);
        if self.s.extension_from >= start(from) {
            return Err(Error::Invalid("spectral extension range"));
        }
        Ok(())
    }

    /// E.2.6.3 and E.2.6.4.2.1
    fn extension_coordinates(&mut self) -> Result<()> {
        for channel in 0..self.full {
            if !self.s.extras[channel].extended {
                self.s.first_extension[channel] = true;
                continue;
            }
            if !std::mem::take(&mut self.s.first_extension[channel]) && !self.b.flag()? {
                if self.s.extras[channel].extension.len() != self.s.extension_bands.count() {
                    return Err(Error::Invalid("no spectral extension coordinates"));
                }
                continue;
            }
            let offset = self.b.read(5)? as f32 / 32.0;
            let master = self.b.read(2)? * 3;
            let bands = &self.s.extension_bands;
            let end = bands.edges[bands.count()] as f32;
            let extras = &mut self.s.extras[channel];
            (extras.extension, extras.noise, extras.copied) = Default::default();
            for (_, bins) in bands.iter() {
                let (exponent, mantissa) = (self.b.read(4)?, self.b.read(2)? as f32);
                let mantissa = if exponent == 15 { mantissa / 4.0 } else { (mantissa + 4.0) / 8.0 };
                extras.extension.push(mantissa * 32.0 * (-((exponent + master) as f32)).exp2());
                let ratio = ((bins.start + bins.end) as f32 / 2.0 / end - offset).clamp(0.0, 1.0);
                extras.noise.push(ratio.sqrt());
                extras.copied.push((1.0 - ratio).sqrt());
            }
        }
        Ok(())
    }

    fn rematrix_flags(&mut self) -> Result<()> {
        for band in 0..self.s.rematrix_bands {
            self.s.rematrix[band] = self.b.flag()?;
        }
        Ok(())
    }

    /// 6.1.3: where each channel ends, and its exponents
    #[allow(clippy::needless_range_loop)] // The channels go across several arrays
    fn exponents(&mut self, strategies: [u8; 7], first: bool) -> Result<()> {
        let coupling_start = self.s.channels[COUPLING].start;
        for channel in 0..self.full {
            if strategies[channel] == 0 {
                if first {
                    return Err(Error::Invalid("no exponents"));
                }
                continue;
            }
            let extras = &self.s.extras[channel];
            self.s.channels[channel].end = if extras.coupled {
                coupling_start
            } else if extras.extended {
                self.s.extension_bands.edges[0] as usize
            } else {
                match self.b.read(6)? as usize {
                    code @ 0..=60 => (code + 12) * 3 + 37,
                    _ => return Err(Error::Invalid("bandwidth")),
                }
            };
        }
        if self.s.coupling && first && strategies[COUPLING] == 0 || self.h.lfe && first && strategies[LFE] == 0 {
            return Err(Error::Invalid("no exponents"));
        }
        for channel in self.s.coupling.then_some(COUPLING).into_iter().chain(self.coded()) {
            if strategies[channel] == 0 {
                continue;
            }
            // How many bins share an exponent
            let size = [0, 1, 2, 4][strategies[channel] as usize];
            let c = &mut self.s.channels[channel];
            c.stale = true;
            let mut last = self.b.read(4)? as i32;
            let (mut bin, groups) = if channel == COUPLING {
                last *= 2;
                (c.start, (c.end - c.start) / (3 * size))
            } else {
                c.exponents[0] = last as u8;
                (1, (c.end - 1).div_ceil(3 * size))
            };
            for _ in 0..groups {
                let code = self.b.read(7)? as i32;
                if code >= 125 {
                    return Err(Error::Invalid("exponent"));
                }
                for change in [code / 25, code % 25 / 5, code % 5] {
                    last += change - 2;
                    if !(0..=24).contains(&last) {
                        return Err(Error::Invalid("exponent"));
                    }
                    // The last group can go past the end
                    let end = (bin + size).min(256);
                    c.exponents[bin.min(end)..end].fill(last as u8);
                    bin += size;
                }
            }
            if channel < FULL {
                self.b.skip(2)?; // gainrng
            }
        }
        Ok(())
    }

    fn read_model(&mut self) -> Result<()> {
        let mut codes = [0; 5];
        for (code, bits) in codes.iter_mut().zip([2, 2, 2, 2, 3]) {
            *code = self.b.read(bits)?;
        }
        self.s.model = Model::new(self.h.sample_rate_code, codes);
        self.all_stale();
        Ok(())
    }

    fn read_leaks(&mut self) -> Result<()> {
        let (fast, slow) = (self.b.read(3)? as i32, self.b.read(3)? as i32);
        self.s.leaks = ((fast << 8) + 768, (slow << 8) + 768);
        self.s.channels[COUPLING].stale = true;
        Ok(())
    }

    /// 4.4.3.48 to 4.4.3.57
    fn deltas(&mut self) -> Result<()> {
        let mut new = Vec::with_capacity(6);
        for channel in self.s.coupling.then_some(COUPLING).into_iter().chain(0..self.full) {
            match self.b.read(2)? {
                0 => {}
                1 => new.push(channel),
                2 => {
                    self.s.channels[channel].deltas.clear();
                    self.s.channels[channel].stale = true;
                }
                _ => return Err(Error::Invalid("bit allocation delta")),
            }
        }
        for channel in new {
            let segments = self.b.read(3)? + 1;
            let deltas = (0..segments)
                .map(|_| Ok((self.b.read(5)? as u8, self.b.read(4)? as u8, self.b.read(3)? as u8)))
                .collect::<Result<_>>()?;
            self.s.channels[channel].deltas = deltas;
            self.s.channels[channel].stale = true;
        }
        Ok(())
    }

    fn skip_field(&mut self) -> Result<()> {
        if self.b.flag()? {
            let bytes = self.b.read(9)? as usize;
            self.b.skip(bytes * 8)?;
        }
        Ok(())
    }

    /// The mantissas, and everything that is done with them before the transform
    fn coefficients(&mut self, block: usize, scale: &[f32; 32], noise: &mut Noise) -> Result<()> {
        let mut mantissas = Mantissas::default();
        let mut coupling_read = false;
        // With all the offsets at zero nothing has bits (6.2.2.1)
        let coded =
            || self.s.coupling.then_some(COUPLING).into_iter().chain((0..self.full).chain(self.h.lfe.then_some(LFE)));
        let silent = self.s.coarse_snr == 0 && coded().all(|c| self.s.channels[c].fine_snr == 0);
        let full = self.full;
        for channel in (0..full).chain(self.h.lfe.then_some(LFE)) {
            self.mantissas(channel, block, silent, &mut mantissas, scale)?;
            if channel < full && self.s.extras[channel].dither {
                let gain = dither(self.strategy.hybrid[channel]);
                let c = &mut self.s.channels[channel];
                for bin in c.start..c.end {
                    if c.pointers[bin] == 0 {
                        c.coefficients[bin] = noise.next() * gain * scale[c.exponents[bin] as usize];
                    }
                }
            }
            if channel < full && self.s.extras[channel].coupled {
                if !std::mem::replace(&mut coupling_read, true) {
                    self.mantissas(COUPLING, block, silent, &mut mantissas, scale)?;
                }
                self.uncouple(channel, scale, noise);
            }
        }
        if self.h.acmod == 2 {
            self.rematrix();
        }
        for channel in 0..full {
            if self.s.extras[channel].extended {
                self.extend(channel, noise);
            }
        }
        Ok(())
    }

    /// Reads the mantissas of a channel in this block; the ones with no bits are left at zero
    fn mantissas(
        &mut self,
        channel: usize,
        block: usize,
        silent: bool,
        mantissas: &mut Mantissas,
        scale: &[f32; 32],
    ) -> Result<()> {
        let is_hybrid = self.strategy.hybrid[channel];
        let (b, s) = (&mut self.b, &mut self.s);
        let c = &mut s.channels[channel];
        if std::mem::take(&mut c.stale) || silent {
            if silent {
                c.pointers.fill(0);
                c.stale = true;
            } else {
                let request = Request {
                    exponents: &c.exponents,
                    start: c.start,
                    end: c.end,
                    fast_gain: c.fast_gain,
                    snr_offset: (((s.coarse_snr as i32 - 15) << 4) + c.fine_snr as i32) << 2,
                    leaks: s.leaks,
                    deltas: &c.deltas,
                    table: if is_hybrid { &HYBRID_BIT_ALLOCATION } else { &BIT_ALLOCATION },
                };
                allocate(&s.model, &request, &mut c.pointers)?;
            }
        }
        c.coefficients.fill(0.0);
        if is_hybrid {
            // The first block has the ones of the six
            if block == 0 {
                let mut all = vec![[0.0; 6]; c.end - c.start];
                hybrid(b, &c.pointers[c.start..c.end], &mut all)?;
                c.hybrid = Some(all);
            }
            let all = c.hybrid.as_ref().ok_or(Error::Invalid("hybrid transform"))?;
            for (bin, values) in (c.start..c.end).zip(all) {
                c.coefficients[bin] = values[block] * scale[c.exponents[bin] as usize];
            }
        } else {
            for bin in c.start..c.end {
                if let Some(value) = mantissas.next(b, c.pointers[bin])? {
                    c.coefficients[bin] = value * scale[c.exponents[bin] as usize];
                }
            }
        }
        Ok(())
    }

    /// The part of the coupling channel that is of a channel (6.4.3 and E.2.5.5.2)
    fn uncouple(&mut self, channel: usize, scale: &[f32; 32], noise: &mut Noise) {
        let (all, coupling) = self.s.channels.split_at_mut(COUPLING);
        let (coupling, extras) = (&coupling[0], &self.s.extras[channel]);
        let dither = dither(self.strategy.hybrid[COUPLING]);
        let out = &mut all[channel].coefficients;
        for (band, bins) in self.s.coupling_bands.iter() {
            let gain = extras.coupling.get(band).copied().unwrap_or(0.0);
            let negative = channel == 1 && self.s.phase_flags.get(band) == Some(&true);
            let gain = if negative { -gain } else { gain };
            for bin in bins {
                // The noise is different in each channel
                let value = if coupling.pointers[bin] == 0 && extras.dither {
                    noise.next() * dither * scale[coupling.exponents[bin] as usize]
                } else {
                    coupling.coefficients[bin]
                };
                out[bin] = value * gain;
            }
        }
    }

    /// 6.5.4
    fn rematrix(&mut self) {
        let (left, right) = self.s.channels.split_at_mut(1);
        let (left, right) = (&mut left[0], &mut right[0]);
        let end = left.end.min(right.end);
        for band in 0..self.s.rematrix_bands {
            if self.s.rematrix[band] {
                let bins = REMATRIX_EDGES[band].min(end)..REMATRIX_EDGES[band + 1].min(end);
                for (l, r) in left.coefficients[bins.clone()].iter_mut().zip(&mut right.coefficients[bins]) {
                    (*l, *r) = (*l + *r, *l - *r);
                }
            }
        }
    }

    /// Makes the highest frequencies from the lower ones and noise (E.2.6.4)
    fn extend(&mut self, channel: usize, noise: &mut Noise) {
        let extras = &self.s.extras[channel];
        let bands = &self.s.extension_bands;
        let x = &mut self.s.channels[channel].coefficients;
        let (from, start) = (self.s.extension_from, bands.edges[0] as usize);
        let mut borders = vec![start];
        let mut source = from;
        for (band, bins) in bands.iter() {
            if source + bins.len() > start {
                source = from;
                if band > 0 {
                    borders.push(bins.start);
                }
            }
            for bin in bins {
                if source == start {
                    source = from;
                }
                x[bin] = x[source];
                source += 1;
            }
        }
        let energy: Vec<f32> = bands
            .iter()
            .map(|(_, bins)| (x[bins.clone()].iter().map(|x| x * x).sum::<f32>() / bins.len() as f32).sqrt())
            .collect();
        if let Some(row) = extras.attenuation {
            let [a, b, c] = SPX_ATTENUATION[row];
            for border in borders {
                for (x, gain) in x[border - 2..].iter_mut().zip([a, b, c, b, a]) {
                    *x *= gain;
                }
            }
        }
        for (band, bins) in bands.iter() {
            let gain = extras.extension[band];
            // The noise has a variance of 1: evenly spread, it goes up to √3
            let (noisy, copied) = (energy[band] * extras.noise[band] * 1.732_050_8 * gain, extras.copied[band] * gain);
            for x in &mut x[bins] {
                *x = *x * copied + noise.next() * noisy;
            }
        }
    }
}

/// How loud the noise in the place of a mantissa with no bits is (6.3.4). With the hybrid transform there are six
/// mantissas for the six blocks, and undoing it leaves the noise of each block √6 times louder
fn dither(hybrid: bool) -> f32 {
    std::f32::consts::FRAC_1_SQRT_2 * if hybrid { 2.449_489_7 } else { 1.0 }
}

/// Where the bands of rematrixing start, and where the last one ends (table 6.25)
const REMATRIX_EDGES: [usize; 5] = [13, 25, 37, 61, 253];

/// How many of them there are when coupling or the spectral extension start at the bin `limit` (table 4.10 and E.2.3.2)
fn rematrix_bands(limit: usize) -> usize {
    REMATRIX_EDGES[..4].iter().filter(|start| **start < limit).count()
}

/// The gain of a `dynrng` (6.7.2.2): the upper three bits are a power of two and the other five a fraction. To apply
/// only a part, the whole word is scaled
fn range_gain(word: i32, part: f32) -> f32 {
    let word = word as f32 * part;
    let power = (word / 32.0).floor();
    (power + 1.0).exp2() * (32.0 + word - 32.0 * power) / 64.0
}

/// A bit that says whether there are `n` more
fn skip_if(b: &mut BitReader<'_>, n: usize) -> Result<()> {
    if b.flag()? {
        b.skip(n)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_range_control_goes_from_minus_24_to_plus_24_db() {
        let db = |word, part| 20.0 * range_gain(word, part).log10();
        assert_eq!(range_gain(0, 1.0), 1.0);
        for (word, part, expected) in
            [(127, 1.0, 23.95), (-128, 1.0, -24.08), (-32, 1.0, -6.02), (-128, 0.5, -12.04), (100, 0.0, 0.0)]
        {
            assert!((db(word, part) - expected).abs() < 0.01, "{word}, {part}: {}", db(word, part));
        }
    }

    /// The bands that go together by default in E-AC-3 (tables E.1.10, E.1.12 and E.1.13)
    #[test]
    fn default_bands() {
        let spx = Bands::new(2, 17, &SPX_BANDS, |s| 25 + 12 * s);
        assert_eq!(spx.edges, [49, 61, 73, 85, 97, 109, 133, 157, 181, 205, 229]);
        let coupling = Bands::new(0, 18, &COUPLING_BANDS, |s| 37 + 12 * s);
        assert_eq!(coupling.edges, [37, 49, 61, 73, 85, 97, 109, 121, 145, 181, 253]);
        let enhanced = Bands::new(4, 22, &ENHANCED_BANDS, |s| ENHANCED_START[s] as usize);
        assert_eq!(enhanced.edges, [37, 49, 61, 73, 85, 109, 133, 157, 205, 253]);
    }
}
