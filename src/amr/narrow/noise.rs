// Ported to Rust from the AMR-NB decoder of OpenCORE (opencore-amr 0.1.6): noise between words, and the noise behind them.
// Copyright (C) 1998-2009 PacketVideo; portions (C) 3GPP Organizational Partners. It has changes: it is written again in
// another language. Under the Apache License 2.0, which is in LICENSES/OpenCORE.txt

//! When nobody talks, the encoder sends only what the noise is like, from time to time (DTX)

use super::super::ops::*;
use super::super::pauses::{Pauses, State};
use super::parameters::Energy;
use super::spectrum::*;
use super::{Mode, FRAME, ORDER, SUBFRAME};

const FRAMES: usize = 8;

/// What each rate has to add to the energy of the noise
const MORE_ENERGY: [i16; 8] = [-1023, -878, -732, -586, -440, -294, -148, 0];

pub(super) struct Noise {
    pub pauses: Pauses,
    /// One divided by the frames between two of those
    step: i16,
    energy: i16,
    old_energy: i16,
    random: i32,
    lsp: [i16; ORDER],
    old_lsp: [i16; ORDER],
    /// The last eight frames of voice, in a ring
    lsf_history: [[i16; ORDER]; FRAMES],
    energy_history: [i16; FRAMES],
    last: usize,
    changes: [[i16; ORDER]; FRAMES],
    prediction_gain: i16,
    more_energy: i16,
}

impl Noise {
    pub fn new() -> Self {
        let lsf = [1384, 2077, 3420, 5108, 6742, 8122, 9863, 11092, 12714, 13701];
        Self {
            pauses: Pauses::new(),
            step: 1 << 13,
            energy: 3500,
            old_energy: 3500,
            random: 0x7081_6958,
            lsp: FLAT,
            old_lsp: FLAT,
            lsf_history: [lsf; FRAMES],
            energy_history: [3500; FRAMES],
            last: 0,
            changes: [[0; ORDER]; FRAMES],
            prediction_gain: 0,
            more_energy: 0,
        }
    }

    /// Makes a frame, and also gives its filter
    pub fn run(
        &mut self,
        state: State,
        mode: Mode,
        p: &[i16],
        lsf: &mut Frequencies,
        energy: &mut Energy,
        memory: &mut [i16; ORDER],
    ) -> ([i16; FRAME], Filter) {
        if self.pauses.hangover_added && self.pauses.has_news {
            self.learn(mode);
        }
        if self.pauses.has_news {
            (self.old_lsp, self.old_energy) = (self.lsp, self.energy);
            if self.pauses.has_data {
                let frames = self.pauses.since.min(32);
                self.pauses.since = 0;
                self.step = if frames >= 2 { div(1 << 10, shl(frames, 10)) } else { 1 << 14 };
                self.lsp = lsf.read_noise(p);
                self.energy = if p[4] == 0 { i16::MIN } else { shl(p[4], 9).wrapping_sub(5120) };
                if !self.pauses.updated || self.pauses.state == State::Speech {
                    (self.old_lsp, self.old_energy) = (self.lsp, self.energy);
                }
            }
            let start = ((self.energy >> 1).wrapping_sub(9000)).clamp(-14436, 0);
            energy.past = [start; 4];
            energy.past_122 = [mult(start, 5443); 4];
        }
        let more = ((((MORE_ENERGY[mode as usize] as i32) << 5) * 3277) >> 15) as i16 >> 5;
        self.more_energy = mult(self.more_energy, 29491).saturating_add(more);

        // Between the last two ones
        let part = shl(self.pauses.since + 1, 10);
        let part = match mult(part, self.step) {
            1025.. => 16384,
            part => shl(part, 4),
        };
        let mut level = l_mac(l_mult(part, self.energy), 16384 - part, self.old_energy);
        let lsp = std::array::from_fn(|i| {
            let new = mult(part, self.lsp[i]);
            shl(new.saturating_add(mult(16384 - part, self.old_lsp[i])), 1)
        });
        let much = 4096 - mult(self.prediction_gain.wrapping_sub(2457), 9830);
        let much = match much {
            4096.. => 32767,
            much => much.max(0) << 3,
        };
        let which = pseudonoise(&mut self.random, 3) as usize;
        let here = lsp_to_lsf(&lsp);
        let changed: [i16; ORDER] = std::array::from_fn(|i| here[i].saturating_add(mult(much, self.changes[which][i])));
        lsf.last = separate(here);
        let filter = lsp_to_filter(&lsf_to_lsp(&lsf.last));
        let changed = lsp_to_filter(&lsf_to_lsp(&separate(changed)));

        // The gain of the filter is taken out of the energy
        let mut left = 32767;
        for k in reflection(&filter) {
            left = mult(left, 32767 - ((k as i32 * k as i32) >> 15) as i16);
        }
        let (exponent, fraction) = logarithm(left as i32);
        let gain = shl(exponent - 15, 12).saturating_add(fraction >> 3);
        let gain = 0i16.saturating_sub(gain) >> 1;
        self.prediction_gain = mult(29491, self.prediction_gain).saturating_add(mult(3277, gain));
        level = (level >> 10).saturating_add(4 * 65536);
        level = level.saturating_sub(l_shl(gain as i32, 4)).saturating_add(l_shl(self.more_energy as i32, 5));
        let level = power((level >> 16) as i16, (level >> 1 & 0x7fff) as i16) as i16;

        let mut out = [0i16; FRAME];
        for out in out.chunks_exact_mut(SUBFRAME) {
            let mut pulses = [0i16; SUBFRAME];
            for i in 0..10 {
                let place = pseudonoise(&mut self.random, 2) as usize * 10 + i;
                pulses[place] = if pseudonoise(&mut self.random, 1) > 0 { 4096 } else { -4096 };
            }
            let voice = synthesis(&changed, &pulses.map(|x| mult(level, x)), memory);
            memory.copy_from_slice(&voice[SUBFRAME - ORDER..]);
            out.copy_from_slice(&voice);
        }

        if state == State::Fading {
            let frames = if self.pauses.since > 0 { self.pauses.since.min(32) } else { 8 };
            self.step = div(1 << 10, shl(frames, 10));
            self.pauses.since = 0;
            (self.old_lsp, self.old_energy) = (self.lsp, self.energy);
            self.energy = self.energy.wrapping_sub(256).max(0);
        }
        self.pauses.end();
        (out, filter)
    }

    /// What the noise is like, from the last frames of voice
    fn learn(&mut self, mode: Mode) {
        self.more_energy = MORE_ENERGY[mode as usize];
        let next = (self.last + 1) % FRAMES;
        self.lsf_history[next] = self.lsf_history[self.last];
        self.energy_history[next] = self.energy_history[self.last];
        self.energy = self.energy_history.iter().rev().fold(0i16, |sum, x| sum.saturating_add(x >> 3));
        let mean: [i16; ORDER] =
            std::array::from_fn(|i| (self.lsf_history.iter().map(|lsf| lsf[i] as i32).sum::<i32>() >> 3) as i16);
        self.lsp = lsf_to_lsp(&mean);
        self.energy = self.energy.saturating_sub(self.more_energy);
        const SCALE: [i16; ORDER] = [20000, 20000, 20000, 20000, 20000, 18000, 16384, 8192, 0, 0];
        for (changes, lsf) in self.changes.iter_mut().zip(&self.lsf_history) {
            *changes = std::array::from_fn(|i| {
                let change = mult(lsf[i].saturating_sub(mean[i]), SCALE[i]);
                let mut size = change.saturating_abs();
                if size > 655 {
                    size = (655 + ((size - 655) >> 2)).min(1310);
                }
                if change < 0 {
                    -size
                } else {
                    size
                }
            });
        }
    }

    /// Every frame of voice can be the start of the noise
    pub fn remember(&mut self, lsf: &[i16; ORDER], voice: &[i16; FRAME]) {
        self.last = (self.last + 1) % FRAMES;
        self.lsf_history[self.last] = *lsf;
        let energy = voice.iter().rev().fold(0i32, |sum, x| l_mac(sum, *x, *x));
        let (exponent, fraction) = logarithm(energy);
        self.energy_history[self.last] = (shl(exponent, 10).wrapping_add(fraction >> 5)).wrapping_sub(7497 + 1024);
    }
}

/// Bits from a register that goes round
fn pseudonoise(register: &mut i32, bits: u32) -> i16 {
    let mut noise = 0;
    for _ in 0..bits {
        noise = noise << 1 | (*register & 1) as i16;
        let new = (*register ^ *register >> 28) & 1;
        *register = *register >> 1 | new << 30;
    }
    noise
}

/// The reflection coefficients of a filter, or zeros if it is not stable
fn reflection(filter: &Filter) -> [i16; ORDER] {
    let mut a: [i16; ORDER] = std::array::from_fn(|i| filter[i + 1]);
    let mut out = [0i16; ORDER];
    for i in (0..ORDER).rev() {
        if a[i].saturating_abs() >= 4096 {
            return [0; ORDER];
        }
        out[i] = a[i] << 3;
        let left = i32::MAX.saturating_sub(l_mult(out[i], out[i]));
        let shift = norm(left);
        let inverse = div(16384, round(l_shl(left, shift)));
        let last = a;
        for j in 0..i {
            let x = round(l_msu((last[j] as i32) << 16, out[i], last[i - j - 1]));
            let x = l_shr_round(l_mult(inverse, x), 15 - shift);
            if x.saturating_abs() > 32767 {
                return [0; ORDER];
            }
            a[j] = x as i16;
        }
    }
    out
}

/// Finds out if there is noise behind the voice
pub(super) struct Background {
    energies: [i16; 60],
    frames: i16,
    /// Frames since the last ones with a clear pitch
    pub without_voice: i16,
    pub found: bool,
}

impl Background {
    pub fn new() -> Self {
        Self { energies: [0; 60], frames: 0, without_voice: 0, found: false }
    }

    pub fn update(&mut self, pitch_gains: &[i16; 9], voice: &[i16; FRAME]) {
        let sum = voice.iter().rev().fold(0i32, |sum, x| l_mac(sum, *x, *x));
        let energy = if sum > 0x1fff_ffff { 32767 } else { (sum >> 14) as i16 };
        let largest = |x: &[i16]| x.iter().copied().max().unwrap_or(0);
        let floor = shl(self.energies.iter().copied().min().unwrap_or(0), 4);
        let steady = largest(&self.energies[..56]) > 20
            && (21..17578).contains(&energy)
            && (energy < floor || largest(&self.energies[40..]) < 1953);
        self.frames = if steady { (self.frames + 1).min(30) } else { 0 };
        self.found = self.frames > 1;
        push(&mut self.energies, energy);

        let limit = match self.frames {
            16.. => 16383,
            9.. => 15565,
            _ => 13926,
        };
        let last: [i16; 5] = std::array::from_fn(|i| pitch_gains[i + 4]);
        let middle = if self.frames > 20 { median(pitch_gains) } else { median(&last) };
        self.without_voice = if middle > limit { 0 } else { (self.without_voice + 1).min(10) };
    }
}
