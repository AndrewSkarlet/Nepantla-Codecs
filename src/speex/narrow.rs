// Ported to Rust from libspeex 1.2.1 (nb_celp.c, ltp.c, cb_search.c, quant_lsp.c, modes.c and filters.c).
// Copyright 2002-2008 Xiph.org Foundation, Jean-Marc Valin, David Rowe and others. All rights reserved.
// Under their 3-clause BSD licence, which is in LICENSES/Speex.txt

//! The part that every stream has: the voice up to 4 kHz, in frames of 160 samples

use super::filters::*;
use super::tables::*;
use crate::bits::BitReader;
use crate::{Error, Result};

pub(super) const FRAME: usize = 160;
const SUBFRAME: usize = 40;
const SHORTEST_PITCH: i32 = 17;
const LONGEST_PITCH: i32 = 144;

/// How much of the excitation is kept: what the comb filter needs of the past, and a little of what comes next
const PAST: usize = 2 * LONGEST_PITCH as usize + SUBFRAME + 6;
const KEPT: usize = PAST + FRAME + 6;

/// The least distance between two line spectral pairs
const MARGIN: f32 = 0.002;

/// Shapes that are put one after another to make the excitation
pub(super) struct Shapes {
    pub shapes: &'static [i8],
    pub size: usize,
    pub bits: u32,
    pub signed: bool,
}

impl Shapes {
    pub fn read(&self, b: &mut BitReader<'_>, out: &mut [f32]) -> Result<()> {
        for out in out.chunks_exact_mut(self.size) {
            let sign = if self.signed && b.flag()? { -1.0 } else { 1.0 };
            let at = b.read(self.bits)? as usize * self.size;
            for (out, x) in out.iter_mut().zip(&self.shapes[at..]) {
                *out = sign * 0.03125 * *x as f32;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Pitch {
    /// One for the whole frame, with its gain
    Forced,
    /// One for the whole frame, and three gains for each subframe
    Frame,
    /// One for each subframe, with three gains
    Subframe,
}

/// The rates of the encoder
struct Mode {
    pitch: Pitch,
    /// All the numbers of the line spectral pairs, and of the gains
    fine: bool,
    /// Bits of the gain of each subframe
    gain_bits: u32,
    twice: bool,
    /// `None` is noise
    shapes: Option<Shapes>,
    /// How much of the comb filter
    comb: f32,
}

const fn shapes(shapes: &'static [i8], size: usize, bits: u32) -> Option<Shapes> {
    Some(Shapes { shapes, size, bits, signed: false })
}

#[rustfmt::skip]
const MODES: [Mode; 8] = [
    Mode { pitch: Pitch::Forced, fine: false, gain_bits: 0, twice: false, shapes: None, comb: -1.0 },
    Mode { pitch: Pitch::Frame, fine: false, gain_bits: 0, twice: false, shapes: shapes(&SHAPES_10_16, 10, 4), comb: 0.6 },
    Mode { pitch: Pitch::Subframe, fine: false, gain_bits: 1, twice: false, shapes: shapes(&SHAPES_10_32, 10, 5), comb: 0.55 },
    Mode { pitch: Pitch::Subframe, fine: false, gain_bits: 1, twice: false, shapes: shapes(&SHAPES_8_128, 8, 7), comb: 0.45 },
    Mode { pitch: Pitch::Subframe, fine: true, gain_bits: 3, twice: false, shapes: shapes(&SHAPES_5_64, 5, 6), comb: 0.25 },
    Mode { pitch: Pitch::Subframe, fine: true, gain_bits: 3, twice: false, shapes: shapes(&SHAPES_5_256, 5, 8), comb: 0.15 },
    Mode { pitch: Pitch::Subframe, fine: true, gain_bits: 3, twice: true, shapes: shapes(&SHAPES_5_64, 5, 6), comb: 0.05 },
    Mode { pitch: Pitch::Forced, fine: false, gain_bits: 0, twice: false, shapes: shapes(&SHAPES_20_32, 20, 5), comb: 0.5 },
];

/// The gain of a subframe, for the modes with one bit and with three
const GAIN_1: [f32; 2] = [0.70469, 1.05127];
const GAIN_3: [f32; 8] = [0.061130, 0.163546, 0.310413, 0.428220, 0.555887, 0.719055, 0.938694, 1.326874];

pub(super) struct Narrow {
    /// The stream has high bands
    wide: bool,
    /// The excitation. The one of this frame starts at `PAST`
    excitation: [f32; KEPT],
    random: Random,
    lsp: Option<[f32; 10]>,
    lpc: [f32; 10],
    synthesis: [f32; 10],
    high_pass: [f32; 2],
    voice: Voice,
    /// What the high band needs: the last mode was noise, the answer of the filter at 4 kHz, and the excitation without
    /// the pitch
    pub silent: bool,
    pub at_the_top: [f32; 4],
    pub innovation: [f32; FRAME],
}

/// The pulses of the lowest rate
#[derive(Default)]
struct Voice {
    next: i32,
    last_pulse: f32,
    last_noise: f32,
    mean: f32,
}

impl Narrow {
    pub fn new(wide: bool) -> Self {
        Self {
            wide,
            excitation: [0.0; KEPT],
            random: Random(1000),
            lsp: None,
            lpc: [0.0; 10],
            synthesis: [0.0; 10],
            high_pass: [0.0; 2],
            voice: Voice::default(),
            silent: false,
            at_the_top: [0.0; 4],
            innovation: [0.0; FRAME],
        }
    }

    /// How loud the excitation of each subframe is
    pub fn loudness(&self) -> [f32; 4] {
        std::array::from_fn(|i| rms(&self.excitation[PAST + i * SUBFRAME..][..SUBFRAME]))
    }

    /// Decodes a frame of a mode, as [`next_mode`] gives it
    pub fn decode(&mut self, b: &mut BitReader<'_>, mode: usize, out: &mut [f32]) -> Result<()> {
        self.excitation.copy_within(FRAME.., 0);
        self.innovation = [0.0; FRAME];
        if mode == 0 {
            // Nothing was sent: noise as loud as the last frame
            let size = rms(&self.excitation[PAST..PAST + FRAME]);
            self.excitation[PAST..PAST + FRAME].iter_mut().for_each(|x| *x = self.random.next(size));
            self.lsp = None;
            out.copy_from_slice(&self.excitation[PAST..PAST + FRAME]);
            synthesis(out, &widen(0.93, &self.lpc), &mut self.synthesis);
            return Ok(());
        }
        let number = mode;
        let mode = &MODES[mode - 1];
        let lsp = read_lsp(b, mode.fine)?;
        let from = self.lsp.unwrap_or(lsp);
        let frame_pitch = if mode.pitch == Pitch::Subframe { 0 } else { SHORTEST_PITCH + b.read(7)? as i32 };
        let frame_pitch_gain = if mode.pitch == Pitch::Forced { 0.066667 * b.read(4)? as f32 } else { 0.0 };
        let gain = (b.read(5)? as f64 / 3.5).exp() as f32;
        if number == 1 {
            self.silent = b.read(4)? == 15;
        } else {
            self.silent = false;
        }

        let (mut best_pitch, mut best_gain) = (40, 0.0f32);
        for sub in 0..4 {
            let at = PAST + sub * SUBFRAME;
            self.excitation[at..at + SUBFRAME].fill(0.0);
            let (pitch, pitch_gain) = match mode.pitch {
                Pitch::Forced => {
                    let pitch_gain = frame_pitch_gain.min(0.99);
                    for i in at..at + SUBFRAME {
                        self.excitation[i] = self.excitation[i - frame_pitch as usize] * pitch_gain;
                    }
                    (frame_pitch, pitch_gain)
                }
                _ => self.three_taps(b, mode, frame_pitch, at)?,
            };
            // The pitch for the comb filter: a multiple of another one is not better, unless it is much stronger
            let near = |a: i32, b: i32| (2..5).any(|n| (n * a - b).abs() < n + 1);
            if pitch_gain > best_gain && !near(best_pitch, pitch)
                || pitch_gain > 0.6 * best_gain && near(pitch, best_pitch)
                || 0.67 * pitch_gain > best_gain && near(best_pitch, pitch)
            {
                best_pitch = pitch;
                best_gain = best_gain.max(pitch_gain);
            }

            let gain = match mode.gain_bits {
                1 => GAIN_1[b.read(1)? as usize] * gain,
                3 => GAIN_3[b.read(3)? as usize] * gain,
                _ => gain,
            };
            let innovation = &mut self.innovation[sub * SUBFRAME..][..SUBFRAME];
            if let Some(shapes) = &mode.shapes {
                shapes.read(b, innovation)?;
                innovation.iter_mut().for_each(|x| *x *= gain);
                if mode.twice {
                    let mut second = [0.0; SUBFRAME];
                    shapes.read(b, &mut second)?;
                    innovation.iter_mut().zip(second).for_each(|(x, s)| *x += s * (0.454545 * gain));
                }
            } else {
                innovation.iter_mut().for_each(|x| *x = self.random.next(1.0) * gain);
            }
            let excitation = &mut self.excitation[at..at + SUBFRAME];
            excitation.iter_mut().zip(&*innovation).for_each(|(x, i)| *x += i);
            if number == 1 {
                self.voice.run(excitation, innovation, frame_pitch, frame_pitch_gain, gain);
            }
        }

        if mode.comb > 0.0 {
            for (half, out) in out.chunks_exact_mut(2 * SUBFRAME).enumerate() {
                comb(&self.excitation, PAST - SUBFRAME + half * 2 * SUBFRAME, out, best_pitch, mode.comb);
            }
        } else {
            out.copy_from_slice(&self.excitation[PAST - SUBFRAME..][..FRAME]);
        }
        for (sub, out) in out.chunks_exact_mut(SUBFRAME).enumerate() {
            // The output is a subframe late, so each one has the filter of the one before
            synthesis(out, &self.lpc, &mut self.synthesis);
            self.lpc = lsp_to_lpc(&interpolate(&from, &lsp, (sub + 1) as f32 / 4.0, MARGIN));
            self.at_the_top[sub] = 1.0 + self.lpc.chunks_exact(2).map(|k| k[1] - k[0]).sum::<f32>();
        }
        high_pass(out, self.wide, &mut self.high_pass);
        self.lsp = Some(lsp);
        Ok(())
    }

    /// The excitation from three samples around the ones of a pitch before. Gives the pitch, and its gain as if it were
    /// only one
    fn three_taps(&mut self, b: &mut BitReader<'_>, mode: &Mode, pitch: i32, at: usize) -> Result<(i32, f32)> {
        let pitch = if mode.pitch == Pitch::Subframe { SHORTEST_PITCH + b.read(7)? as i32 } else { pitch };
        let index = if mode.fine { b.read(7)? } else { b.read(5)? } as usize;
        let table: &[i8] = if mode.fine { &GAINS } else { &GAINS_LOW };
        let gains: [f32; 3] = std::array::from_fn(|i| 0.015625 * table[index * 4 + i] as f32 + 0.5);
        let mut sum = [0.0f32; SUBFRAME];
        for i in 0..3 {
            let back = pitch as usize + 1 - i;
            // What is not there yet is taken from one more pitch before
            for (j, sum) in sum.iter_mut().enumerate().take(back + pitch as usize) {
                let from = if j < back { at + j - back } else { at + j - back - pitch as usize };
                *sum += gains[2 - i] * self.excitation[from];
            }
        }
        // So that no file can make it grow without an end
        self.excitation[at..at + SUBFRAME].iter_mut().zip(sum).for_each(|(x, s)| *x = s.clamp(-32000.0, 32000.0));
        let side = |g: f32| if g > 0.0 { g } else { -0.5 * g };
        Ok((pitch, gains[1].abs() + side(gains[0]) + side(gains[2])))
    }
}

impl Voice {
    fn run(&mut self, excitation: &mut [f32], noise: &[f32], pitch: i32, pitch_gain: f32, gain: f32) {
        let g = (1.5 * (pitch_gain - 0.2)).clamp(0.0, 1.0);
        excitation.fill(0.0);
        while self.next < SUBFRAME as i32 {
            if self.next >= 0 {
                excitation[self.next as usize] = (2.0 * pitch as f32).sqrt() * (g * gain);
            }
            self.next += pitch;
        }
        self.next -= SUBFRAME as i32;
        for (x, noise) in excitation.iter_mut().zip(noise) {
            let pulse = *x;
            *x = 0.7 * pulse + 0.3 * self.last_pulse + ((1.0 - 0.85 * g) * noise - 0.15 * g * self.last_noise);
            self.last_pulse = pulse;
            self.last_noise = *noise;
            self.mean = 0.8 * self.mean + 0.2 * *x;
            *x -= self.mean;
        }
    }
}

fn read_lsp(b: &mut BitReader<'_>, fine: bool) -> Result<[f32; 10]> {
    let mut lsp: [f32; 10] = std::array::from_fn(|i| 0.25 * i as f32 + 0.25);
    let mut add = |lsp: &mut [f32], table: &[i8], scale: f64| -> Result<()> {
        let at = b.read(6)? as usize * lsp.len();
        lsp.iter_mut().zip(&table[at..]).for_each(|(x, t)| *x = (*x as f64 + scale * *t as f64) as f32);
        Ok(())
    };
    add(&mut lsp, &LSP, 0.0039062)?;
    add(&mut lsp[..5], &LSP_LOW_1, 0.0019531)?;
    if fine {
        add(&mut lsp[..5], &LSP_LOW_2, 0.00097656)?;
    }
    add(&mut lsp[5..], &LSP_HIGH_1, 0.0019531)?;
    if fine {
        add(&mut lsp[5..], &LSP_HIGH_2, 0.00097656)?;
    }
    Ok(lsp)
}

/// Between two samples: at three places, and at the sample itself
const BETWEEN: [[f32; 7]; 3] = [
    [-0.011915, 0.046995, -0.152373, 0.614108, 0.614108, -0.152373, 0.046995],
    [-0.0324855, 0.0859768, -0.2042986, 0.9640297, 0.208642, -0.0302054, -0.0063646],
    [-0.0063646, -0.0302054, 0.208642, 0.9640297, -0.2042986, 0.0859768, -0.0324855],
];

const HALF: usize = 2 * SUBFRAME;

/// The samples of about a pitch before that are most like the ones at `at`
fn alike(x: &[f32; KEPT], at: usize, pitch: i32) -> [f32; HALF] {
    let here = &x[at..at + HALF];
    let from = |shift: usize| (at as i32 - pitch - 3 + shift as i32) as usize;
    let whole: [f32; 7] = std::array::from_fn(|i| dot(here, &x[from(i)..][..HALF]));
    let mut best = (whole[0], 0, 0);
    for kind in 0..4 {
        for shift in 0..7 {
            let found = if kind == 0 {
                whole[shift]
            } else {
                let filter = &BETWEEN[kind - 1];
                let inside = 3usize.saturating_sub(shift)..(10 - shift).min(7);
                inside.map(|k| filter[k] * whole[shift + k - 3]).sum()
            };
            if found > best.0 {
                best = (found, kind, shift);
            }
        }
    }
    let (_, kind, shift) = best;
    if kind == 0 {
        return std::array::from_fn(|i| x[from(shift) + i]);
    }
    std::array::from_fn(|i| dot(&BETWEEN[kind - 1], &x[from(shift) + i - 3..][..7]))
}

/// Makes the pitch clearer, by adding what is before and after
fn comb(x: &[f32; KEPT], at: usize, out: &mut [f32], pitch: i32, gain: f32) {
    const LONG: i32 = 40;
    let here = &x[at..at + HALF];
    // With a long pitch the ones after are not there yet, so it takes two of the ones before
    let others = [alike(x, at, pitch), alike(x, at, if pitch > LONG { 2 * pitch } else { -pitch })];
    let shares = if pitch > LONG { [0.7, 0.3] } else { [0.6, 0.6] };
    let size = (1.0 + dot(here, here)).sqrt();
    let least = 0.4 * gain + 0.07;
    let most = 0.5 + 1.72 * (least - 0.07);
    let gains: [f32; 2] = std::array::from_fn(|i| {
        let other = (1000.0 + dot(&others[i], &others[i])).sqrt();
        let equal = (dot(&others[i], here).max(0.0) / size / other).min(1.0);
        shares[i] * (least / (1.0 - most * equal * equal).max(least)) * (size / other)
    });
    for (i, out) in out.iter_mut().enumerate() {
        *out = here[i] + (gains[0] * others[0][i] + gains[1] * others[1][i]);
    }
    // As loud as before
    let new = rms(out).max(1.0);
    let old = rms(here).max(1.0).min(new);
    out.iter_mut().for_each(|x| *x *= old / new);
}

/// What there is at the start of a frame
pub(super) enum Start {
    /// A frame of a mode
    Mode(usize),
    /// How the two channels are different, in 8 bits
    Stereo(u32),
    /// There are no more frames
    End,
}

/// The mode of the next frame. What it does not know is skipped
pub(super) fn next_start(b: &mut BitReader<'_>) -> Result<Start> {
    loop {
        // A high band that this decoder does not use can come first
        for layer in 0.. {
            if b.left() < 5 {
                return Ok(Start::End);
            }
            if !b.flag()? {
                break;
            }
            if layer == 2 {
                return Err(Error::Invalid("too many bands"));
            }
            let size = [4, 36, 112, 192, 352, 4, 4, 4][b.read(3)? as usize];
            b.skip(size - 4)?;
        }
        match b.read(4)? {
            mode @ 0..=8 => return Ok(Start::Mode(mode as usize)),
            13 => {
                let size = b.read(4)? as usize;
                b.skip(5 + 8 * size)?;
            }
            14 => match b.read(4)? as usize {
                9 => return Ok(Start::Stereo(b.read(8)?)),
                id => b.skip([1, 1, 4, 4, 4, 4, 4, 4, 8, 8, 16, 16, 32, 32, 64, 64][id])?,
            },
            15 => return Ok(Start::End),
            _ => return Err(Error::Invalid("mode")),
        }
    }
}
