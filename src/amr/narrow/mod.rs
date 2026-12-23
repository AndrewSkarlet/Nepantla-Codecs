// Ported to Rust from the AMR-NB decoder of OpenCORE (opencore-amr 0.1.6): a frame.
// Copyright (C) 1998-2009 PacketVideo; portions (C) 3GPP Organizational Partners. It has changes: it is written again in
// another language. Under the Apache License 2.0, which is in LICENSES/OpenCORE.txt

//! AMR narrowband: voice up to 4 kHz, in frames of 160 samples

mod clear;
mod noise;
mod parameters;
mod spectrum;
mod tables;

use self::clear::*;
use self::noise::{Background, Noise};
use self::parameters::*;
use self::spectrum::*;
use self::tables::*;
use super::ops::*;
use super::pauses::State;
use super::Received;

pub(super) const FRAME: usize = 160;
const SUBFRAME: usize = 40;
const ORDER: usize = 10;

/// What the longest pitch needs of the past, with the samples around it
const PAST: usize = 143 + 11;

/// The rates, in tenths of kbit/s
#[derive(Clone, Copy, PartialEq, PartialOrd)]
pub(super) enum Mode {
    Mr475,
    Mr515,
    Mr59,
    Mr67,
    Mr74,
    Mr795,
    Mr102,
    Mr122,
}
use Mode::*;

const MODES: [Mode; 8] = [Mr475, Mr515, Mr59, Mr67, Mr74, Mr795, Mr102, Mr122];

/// Bytes of each type of frame, after the first one. There are also types of other systems for the noise, which are
/// skipped, and one for the frames with nothing
pub(super) const SIZES: [Option<usize>; 16] = {
    let mut sizes = [None; 16];
    let known = [12, 13, 15, 17, 19, 20, 26, 31, 5, 6, 5, 5];
    let mut i = 0;
    while i < known.len() {
        sizes[i] = Some(known[i]);
        i += 1;
    }
    sizes[15] = Some(0);
    sizes
};

pub(super) struct Narrow {
    mode: Mode,
    /// The excitation of the past, and the one of this subframe at the end
    excitation: [i16; PAST + SUBFRAME],
    memory: [i16; ORDER],
    lsp: [i16; ORDER],
    lsf: Frequencies,
    lsf_mean: [i16; ORDER],
    sharp: i16,
    pitch: i16,
    /// How many damaged frames there have been, up to 6
    damaged: usize,
    last_was_bad: bool,
    pitch_gains: [i16; 9],
    loudness: [i16; 9],
    energy: Energy,
    lost_pitch: LostGain,
    lost_code: LostGain,
    code_gains: CodeGains,
    spread: Spread,
    background: Background,
    noise: Noise,
    random: i16,
    post_filter: PostFilter,
    high_pass: HighPass,
}

impl Narrow {
    pub fn new() -> Self {
        Self {
            mode: Mr475,
            excitation: [0; PAST + SUBFRAME],
            memory: [0; ORDER],
            lsp: FLAT,
            lsf: Frequencies::new(),
            lsf_mean: LSF_MEAN_5,
            sharp: 0,
            pitch: 40,
            damaged: 0,
            last_was_bad: false,
            pitch_gains: [0; 9],
            loudness: [0; 9],
            energy: Energy::new(),
            lost_pitch: LostGain::pitch(),
            lost_code: LostGain::code(),
            code_gains: CodeGains::new(),
            spread: Spread::new(),
            background: Background::new(),
            noise: Noise::new(),
            random: 21845,
            post_filter: PostFilter::new(),
            high_pass: HighPass::default(),
        }
    }

    /// Before each frame of noise
    fn forget_the_voice(&mut self) {
        let new = Self::new();
        self.excitation = new.excitation;
        self.lsf = new.lsf;
        (self.sharp, self.pitch, self.damaged, self.last_was_bad) = (0, 40, 0, false);
        self.pitch_gains = new.pitch_gains;
        self.lost_pitch = new.lost_pitch;
        self.lost_code = new.lost_code;
        self.code_gains = new.code_gains;
        self.spread = new.spread;
        self.background = new.background;
        self.random = new.random;
    }

    /// Decodes a frame: its type, whether it is right, and its data, which has the right size
    pub fn decode(&mut self, kind: usize, good: bool, data: &[u8], out: &mut [i16; FRAME]) {
        let bit = |i: usize| data[i / 8] >> (7 - i % 8) & 1;
        let mut bits = [0u8; 244];
        let received = match kind {
            0..=7 => {
                self.mode = MODES[kind];
                BIT_ORDER[kind].iter().enumerate().for_each(|(i, to)| bits[*to as usize] = bit(i));
                [Received::SpeechBad, Received::Speech][good as usize]
            }
            8 => {
                (0..39).for_each(|i| bits[i] = bit(i));
                self.mode = MODES[(bits[36] | bits[37] << 1 | bits[38] << 2) as usize];
                match (good, bits[35]) {
                    (false, _) => Received::NoiseBad,
                    (true, 0) => Received::NoiseFirst,
                    _ => Received::NoiseUpdate,
                }
            }
            _ => Received::Nothing,
        };
        let noise = matches!(received, Received::NoiseUpdate | Received::NoiseBad | Received::NoiseFirst);
        let sizes = PARAMETER_BITS[if noise { 8 } else { self.mode as usize }];
        let mut p = [0i16; 57];
        let mut at = 0;
        for (p, size) in p.iter_mut().zip(sizes) {
            *p = bits[at..at + *size as usize].iter().fold(0, |all, bit| all << 1 | *bit as i16);
            at += *size as usize;
        }

        let filters = self.voice(received, &mut p, out);
        self.post_filter.run(self.mode, &filters, out);
        self.high_pass.run(out);
    }

    fn voice(&mut self, received: Received, p: &mut [i16; 57], out: &mut [i16; FRAME]) -> [Filter; 4] {
        let mode = self.mode;
        let state = self.noise.pauses.next(received, false);
        if state != State::Speech {
            self.forget_the_voice();
            let filter;
            (*out, filter) = self.noise.run(state, mode, p, &mut self.lsf, &mut self.energy, &mut self.memory);
            self.code_gains.noise();
            self.lsp = lsf_to_lsp(&self.lsf.last);
            self.update_mean();
            self.noise.pauses.state = state;
            return [filter; 4];
        }

        let bad = received != Received::Speech;
        if received == Received::Nothing {
            // Any parameters are better than none
            self.random = (l_mult(self.random, 31821) >> 1).wrapping_add(13849) as i16;
            let from = &LOST_PARAMETERS[(self.random & 0x7f) as usize..];
            for ((p, x), bits) in p.iter_mut().zip(from).zip(PARAMETER_BITS[mode as usize]) {
                *p = x & ((1i32 << bits) - 1) as i16;
            }
        }
        self.damaged = match (bad, self.damaged) {
            (true, damaged) => (damaged + 1).min(6),
            (false, 6) => 5,
            _ => 0,
        };
        if self.noise.pauses.state != State::Speech {
            self.damaged = 5;
            self.last_was_bad = self.noise.pauses.state == State::Fading;
        }

        let mut p = p.iter().copied();
        let mut p = || p.next().unwrap_or(0);
        let old_lsf = self.lsf.last;
        let (middle, lsp) = if bad {
            for _ in 0..if mode == Mr122 { 5 } else { 3 } {
                p();
            }
            self.lsf.guess(mode)
        } else {
            self.lsf.read(mode, &mut p)
        };
        let filters = filters(mode, &self.lsp, &middle, &lsp);
        self.lsp = lsp;

        // The four lowest rates take more care of the noise behind the voice
        let low = mode <= Mr59;
        let mut two_gains = 0;
        for (sub, out) in out.chunks_exact_mut(SUBFRAME).enumerate() {
            let behind = self.background.found;
            let without_voice = self.background.without_voice;
            let first = sub == 0 || sub == 2 && mode > Mr515;
            let index = p();
            let (mut whole, mut part) = pitch(mode, index, first, self.pitch);
            if bad || mode == Mr122 && !first && index >= 61 {
                let read = whole;
                if mode != Mr122 {
                    self.pitch = (self.pitch + 1).min(143);
                }
                (whole, part) = (self.pitch, 0);
                if behind && without_voice > 4 && low {
                    whole = read;
                }
            }
            self.repeat(whole, part, mode != Mr122);

            let mut pitch_gain = 0;
            let mut sharpness;
            if mode == Mr122 {
                let index = p();
                pitch_gain = if bad { self.lost_pitch.guess(self.damaged) } else { PITCH_GAIN[index as usize] & !3 };
                pitch_gain = self.lost_pitch.update(bad, self.last_was_bad, pitch_gain);
                sharpness = pitch_gain;
            } else {
                sharpness = self.sharp;
            }
            let mut code = pulses(mode, sub, &mut p);
            let sharp = shl(sharpness, 1);
            for i in whole as usize..SUBFRAME {
                code[i] = code[i].saturating_add(mult(code[i - whole as usize], sharp));
            }

            let mut code_gain;
            if matches!(mode, Mr795 | Mr122) {
                if mode == Mr795 {
                    let index = p();
                    pitch_gain = if bad { self.lost_pitch.guess(self.damaged) } else { PITCH_GAIN[index as usize] };
                    pitch_gain = self.lost_pitch.update(bad, self.last_was_bad, pitch_gain);
                }
                let index = p();
                code_gain = if bad { self.guess_code_gain() } else { self.energy.code_gain(mode, index, &code) };
            } else {
                // The lowest rate has one number for each two subframes
                let even = sub % 2 == 0;
                if mode != Mr475 || even {
                    two_gains = p();
                }
                (pitch_gain, code_gain) = if bad {
                    (self.lost_pitch.guess(self.damaged), self.guess_code_gain())
                } else {
                    self.energy.both_gains(mode, two_gains, &code, even)
                };
                pitch_gain = self.lost_pitch.update(bad, self.last_was_bad, pitch_gain);
            }
            code_gain = self.lost_code.update(bad, self.last_was_bad, code_gain);
            sharpness = if mode == Mr122 { pitch_gain } else { pitch_gain.min(13017) };
            if mode == Mr102 && self.pitch > 45 {
                sharpness >>= 2;
            }
            if mode != Mr475 || sub % 2 == 1 {
                self.sharp = pitch_gain.min(13017);
            }
            let sharpness = shl(sharpness, 1);
            let excitation = &mut self.excitation[PAST..];
            let more: [i16; SUBFRAME] = std::array::from_fn(|i| {
                let x = l_mult(mult(excitation[i], sharpness), pitch_gain);
                round(if mode == Mr122 { x >> 1 } else { x })
            });

            if !bad {
                push(&mut self.pitch_gains, pitch_gain);
            }
            let damage = bad || self.last_was_bad;
            if damage && behind && low {
                if pitch_gain > 12288 {
                    pitch_gain = ((pitch_gain - 12288) >> 1) + 12288;
                }
                pitch_gain = pitch_gain.min(14745);
            }
            let lsf = lsf_between(&old_lsf, &self.lsf.last, sub);
            let mixed = self.code_gains.mean(mode, code_gain, &lsf, &self.lsf_mean, damage && behind, without_voice);
            let mixed = if mode > Mr67 && mode != Mr102 { code_gain } else { mixed };

            // What goes on to the next subframes is not what is heard
            let (factor, shift) = if mode == Mr122 { (pitch_gain >> 1, 2) } else { (pitch_gain, 1) };
            let add = |x: i16, code: i16, gain: i16| round(l_shl(l_mac(l_mult(x, factor), code, gain), shift));
            let mut heard: [i16; SUBFRAME] = std::array::from_fn(|i| excitation[i]);
            for (x, code) in excitation.iter_mut().zip(&code) {
                *x = add(*x, *code, code_gain);
            }
            let most = low && without_voice > 3 && behind && bad;
            self.spread.run(mode, &mut code, mixed, pitch_gain, most);
            heard.iter_mut().zip(&code).for_each(|(x, code)| *x = add(*x, *code, mixed));

            let loud = loudness(&heard);
            if low && without_voice > 5 && behind && self.damaged < 4 && damage {
                hold(&mut heard, loud, &self.loudness, without_voice, self.last_was_bad);
            }
            if !(behind && damage && self.damaged < 4) {
                push(&mut self.loudness, loud);
            }
            if sharpness > 16384 {
                let mut clearer: [i16; SUBFRAME] = std::array::from_fn(|i| more[i].saturating_add(heard[i]));
                as_loud_as(&heard, &mut clearer);
                heard = clearer;
            }
            let voice = synthesis(&filters[sub], &heard, &self.memory);
            self.memory.copy_from_slice(&voice[SUBFRAME - ORDER..]);
            out.copy_from_slice(&voice);
            self.excitation.copy_within(SUBFRAME.., 0);
            self.pitch = whole;
        }

        self.background.update(&self.pitch_gains, out);
        self.noise.remember(&self.lsf.last, out);
        self.last_was_bad = bad;
        self.update_mean();
        self.noise.pauses.state = State::Speech;
        filters
    }

    fn guess_code_gain(&mut self) -> i16 {
        self.energy.push_mean();
        self.lost_code.guess(self.damaged)
    }

    fn update_mean(&mut self) {
        for (mean, lsf) in self.lsf_mean.iter_mut().zip(&self.lsf.last) {
            *mean = round(l_mac(l_msu((*mean as i32) << 16, 5243, *mean), 5243, *lsf));
        }
    }

    /// The excitation from the one of a pitch before, in thirds or in sixths of a sample
    fn repeat(&mut self, whole: i16, part: i16, thirds: bool) {
        let mut part = if thirds { -2 * part } else { -part } as i32;
        let mut from = PAST - whole as usize;
        if part < 0 {
            part += 6;
            from -= 1;
        }
        let part = part as usize;
        for i in 0..SUBFRAME {
            let x = &self.excitation[from + i - 9..from + i + 11];
            let sum = (0..10).fold(0x4000i32, |sum, k| {
                let before = x[9 - k] as i32 * BETWEEN[part + 6 * k] as i32;
                sum.wrapping_add(before).wrapping_add(x[10 + k] as i32 * BETWEEN[6 - part + 6 * k] as i32)
            });
            self.excitation[PAST + i] = (sum >> 15) as i16;
        }
    }
}
