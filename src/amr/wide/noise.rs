// Ported to Rust from the AMR-WB decoder of OpenCORE (opencore-amr 0.1.6): noise between words.
// Copyright (C) 1998-2009 PacketVideo; portions (C) 3GPP Organizational Partners. It has changes: it is written again in
// another language. Under the Apache License 2.0, which is in LICENSES/OpenCORE.txt

//! When nobody talks, the encoder sends only what the noise is like, from time to time (DTX)

use super::super::ops::*;
use super::super::pauses::{Pauses, State};
use super::parameters::energy;
use super::spectrum::*;
use super::{random, FRAME, ORDER};

const FRAMES: usize = 8;

pub(super) struct Noise {
    pub pauses: Pauses,
    /// One divided by the frames between two that say what the noise is like
    step: i16,
    energy: i16,
    old_energy: i16,
    isf: Isf,
    old_isf: Isf,
    random: i16,
    /// The last eight frames of voice, in a ring
    isf_history: [Isf; FRAMES],
    energy_history: [i16; FRAMES],
    last: usize,
    /// Whether the noise changes
    changes: bool,
    changes_random: i16,
}

impl Noise {
    pub fn new() -> Self {
        let mut pauses = Pauses::new();
        pauses.state = State::Speech;
        Self {
            pauses,
            step: 1 << 13,
            energy: 3500,
            old_energy: 3500,
            isf: FLAT_ISF,
            old_isf: FLAT_ISF,
            random: 21845,
            isf_history: [FLAT_ISF; FRAMES],
            energy_history: [3500; FRAMES],
            last: 0,
            changes: false,
            changes_random: 21845,
        }
    }

    /// The spectrum and the excitation of a frame
    pub fn run(&mut self, state: State, mut p: impl FnMut(u32) -> usize) -> (Isf, [i16; FRAME]) {
        if self.pauses.hangover_added && self.pauses.has_news {
            // What the noise is like, from the last frames of voice
            let next = (self.last + 1) % FRAMES;
            self.isf_history[next] = self.isf_history[self.last];
            self.energy_history[next] = self.energy_history[self.last];
            let sum = self.energy_history.iter().fold(0i16, |sum, x| sum.saturating_add(*x));
            self.energy = (sum >> 1).wrapping_add(1024).max(0);
            self.isf =
                std::array::from_fn(|i| (self.isf_history.iter().map(|isf| isf[i] as i32).sum::<i32>() >> 3) as i16);
        }
        if self.pauses.has_news {
            (self.old_isf, self.old_energy) = (self.isf, self.energy);
            if self.pauses.has_data {
                let frames = self.pauses.since.min(32);
                self.step = if frames >= 2 { div(1 << 10, shl(frames, 10)) } else { 1 << 14 };
                self.isf = read_noise(&mut p);
                self.energy = mult((p(6) as i16) << 9, 12483);
                self.changes = p(1) == 1;
                if !self.pauses.updated || self.pauses.state == State::Speech {
                    (self.old_isf, self.old_energy) = (self.isf, self.energy);
                }
                self.pauses.since = 0;
            }
        }

        // Between the last two ones
        let part = shl(mult(shl(self.pauses.since, 10), self.step).min(1024), 4);
        let mut level = l_mac(l_mult(part, self.energy), 16384 - part, self.old_energy);
        let mut isf: Isf = std::array::from_fn(|i| {
            shl(mult(part, self.isf[i]).saturating_add(mult(16384 - part, self.old_isf[i])), 1)
        });
        if self.changes {
            let mut change = || {
                let a = random(&mut self.changes_random) >> 1;
                a.wrapping_add(random(&mut self.changes_random) >> 1)
            };
            level = level.saturating_add(l_mult(change(), 75)).max(0);
            let mut lowest = 128;
            for (i, x) in isf[..ORDER - 1].iter_mut().enumerate() {
                let by = (change() as i32 * (256 + 2 * i as i32) + 0x4000) >> 15;
                *x = x.saturating_add(by as i16).max(lowest);
                lowest = x.saturating_add(448);
            }
            isf[ORDER - 2] = isf[ORDER - 2].min(16384);
        }

        let level = level >> 9;
        let level = power((level >> 16) as i16 + 15, (level >> 1 & 0x7fff) as i16);
        let shift = norm(level);
        let level = ((level << shift) >> 16) as i16;
        let noise: [i16; FRAME] = std::array::from_fn(|_| random(&mut self.random) >> 4);
        let (sum, exponent) = energy(&noise);
        let (root, exponent) = inverse_root_normal(sum, exponent);
        let gain = mult(level, (root >> 16) as i16);
        let noise = noise.map(|x| shl(mult(x, gain), exponent + 15 - shift + 4));

        if state == State::Fading {
            self.step = div(1 << 10, shl(self.pauses.since.min(32), 10));
            self.pauses.since = 0;
            self.old_energy = self.energy;
            self.energy = self.energy.wrapping_sub(64).max(0);
        }
        self.pauses.end();
        (isf, noise)
    }

    /// Every frame of voice can be the start of the noise
    pub fn remember(&mut self, isf: &Isf, excitation: impl Iterator<Item = i16>) {
        self.last = (self.last + 1) % FRAMES;
        self.isf_history[self.last] = *isf;
        let (exponent, fraction) = logarithm(excitation.fold(0, |sum, x| l_mac(sum, x, x)) >> 1);
        self.energy_history[self.last] = (exponent << 7) + (fraction >> 8) - 1024;
    }
}
