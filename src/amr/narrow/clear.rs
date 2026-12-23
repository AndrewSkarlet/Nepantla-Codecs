// Ported to Rust from the AMR-NB decoder of OpenCORE (opencore-amr 0.1.6): what makes the voice clearer.
// Copyright (C) 1998-2009 PacketVideo; portions (C) 3GPP Organizational Partners. It has changes: it is written again in
// another language. Under the Apache License 2.0, which is in LICENSES/OpenCORE.txt

//! What makes the voice sound better after decoding it

use super::super::ops::*;
use super::spectrum::*;
use super::tables::*;
use super::{Mode, FRAME, ORDER, SUBFRAME};

/// The loudness of the pulses of the last subframes, for the noise behind the voice to be even
pub(super) struct CodeGains {
    last: [i16; 7],
    /// How long the spectrum has been changing, and since when it does not
    changing: i16,
    pub steady: i16,
}

impl CodeGains {
    pub fn new() -> Self {
        Self { last: [0; 7], changing: 0, steady: 0 }
    }

    /// When a frame of noise comes
    pub fn noise(&mut self) {
        (self.changing, self.steady) = (20, 0);
    }

    /// `lost`: this frame or the last one is damaged, and there is noise behind
    pub fn mean(
        &mut self,
        mode: Mode,
        gain: i16,
        lsf: &[i16; ORDER],
        mean: &[i16; ORDER],
        lost: bool,
        voice: i16,
    ) -> i16 {
        push(&mut self.last, gain);
        let difference = lsf.iter().zip(mean).fold(0i16, |sum, (lsf, mean)| {
            let far = mean.saturating_sub(*lsf).saturating_abs();
            let (a, b) = (norm16(far) - 1, norm16(*mean));
            sum.saturating_add(shr(div(shl(far, a), shl(*mean, b)), 2 + a - b))
        });
        self.changing = if difference > 5325 { self.changing.saturating_add(1) } else { 0 };
        if self.changing > 10 {
            self.steady = 0;
        }
        let mut mixed = gain;
        if mode <= Mode::Mr67 || mode == Mode::Mr102 {
            let lowest = lost && mode <= Mode::Mr59;
            let much = (difference - if lowest && voice > 1 { 4506 } else { 3277 }).max(0);
            let mut much = if much > 2048 { 8192 } else { shl(much, 2) };
            if self.steady < 40 || difference > 5325 {
                much = 8192;
            }
            let (from, part) = if lowest { (0, 4681) } else { (2, 6554) };
            let mean = round(self.last[from..].iter().fold(0, |sum, x| l_mac(sum, part, *x)));
            let sum = l_msu(l_mac(l_mult(much, gain), 8192, mean), much, mean);
            mixed = round(l_shl(sum, 2));
        }
        self.steady = self.steady.saturating_add(1);
        mixed
    }
}

/// Spreads the pulses when there are few of them and the voice has no clear pitch
pub(super) struct Spread {
    pitch_gains: [i16; 5],
    state: i16,
    gain: i16,
    onset: i16,
}

impl Spread {
    pub fn new() -> Self {
        Self { pitch_gains: [0; 5], state: 0, gain: 0, onset: 0 }
    }

    /// `most`: as much as it can be
    pub fn run(&mut self, mode: Mode, code: &mut [i16; SUBFRAME], gain: i16, pitch_gain: i16, most: bool) {
        self.pitch_gains.copy_within(..4, 1);
        self.pitch_gains[0] = pitch_gain;
        let mut state = match pitch_gain {
            14746.. => 2,
            9831.. => 1,
            _ => 0,
        };
        if gain > round(l_shl(l_mult(self.gain, 16384), 2)) {
            self.onset = 2;
        } else {
            self.onset = (self.onset - 1).max(0);
        }
        if self.onset == 0 && self.pitch_gains.iter().filter(|g| **g < 9830).count() > 2 {
            state = 0;
        }
        if state > self.state + 1 && self.onset == 0 {
            state -= 1;
        }
        if state < 2 && self.onset > 0 {
            state += 1;
        }
        if gain < 10 {
            state = 2;
        }
        if most {
            state = 0;
        }
        (self.state, self.gain) = (state, gain);
        if matches!(mode, Mode::Mr122 | Mode::Mr102 | Mode::Mr74) || state == 2 {
            return;
        }
        let shape = match (mode, state) {
            (Mode::Mr795, 0) => &SPREAD_795_LOW,
            (Mode::Mr795, _) => &SPREAD_795_MIDDLE,
            (_, 0) => &SPREAD_LOW,
            _ => &SPREAD_MIDDLE,
        };
        let pulses = std::mem::replace(code, [0; SUBFRAME]);
        for (place, pulse) in pulses.iter().enumerate().filter(|p| *p.1 != 0) {
            for (i, x) in shape.iter().enumerate() {
                let to = &mut code[(place + i) % SUBFRAME];
                *to = to.saturating_add(mult(*pulse, *x));
            }
        }
    }
}

/// The energy, with four bits less
fn energy(x: &[i16]) -> i32 {
    match x.iter().fold(0i32, |sum, x| l_mac(sum, *x, *x)) {
        i32::MAX => x.iter().fold(0i32, |sum, x| l_mac(sum, x >> 2, x >> 2)),
        sum => sum >> 4,
    }
}

/// Makes `x` as loud as another one
pub(super) fn as_loud_as(like: &[i16; SUBFRAME], x: &mut [i16; SUBFRAME]) {
    if let Some(gain) = how_much_louder(energy(like), energy(x)) {
        let gain = round(l_shl(gain >> 1, 9));
        x.iter_mut().for_each(|x| *x = (l_mult(*x, gain) >> 13).clamp(-32768, 32767) as i16);
    }
}

/// The square root of an energy, for comparing how loud two subframes are
pub(super) fn loudness(x: &[i16; SUBFRAME]) -> i16 {
    let sum = x.iter().fold(0i32, |sum, x| l_mac(sum, *x, *x)) >> 1;
    if sum <= 0 {
        return 0;
    }
    let shift = norm(sum) & !1;
    let x = l_shl(sum, shift) >> 10;
    let (i, rest) = ((x >> 15) as usize & 63, (x & 0x7fff) as i16);
    let i = if i > 15 { i - 16 } else { i };
    let root = l_msu((ROOT[i] as i32) << 16, ROOT[i] - ROOT[i + 1], rest);
    (l_shr(root, (shift >> 1) + 15) >> 2) as i16
}

/// Lowers a subframe with damaged frames near and with noise behind it, if it is much louder than the last ones
pub(super) fn hold(x: &mut [i16; SUBFRAME], loudness: i16, last: &[i16; 9], without_voice: i16, last_was_bad: bool) {
    let mut mean = median(last);
    let before = ((last[7] as i32 + last[8] as i32) >> 1) as i16;
    let before = before.min(last[8]);
    if loudness >= mean || loudness <= 5 {
        return;
    }
    let mut most = shl(before, 2);
    if without_voice < 7 || last_was_bad {
        most = most.saturating_sub(before);
    }
    mean = mean.min(most);
    let shift = norm16(loudness);
    let ratio = l_mult(mean, div(16383, shl(loudness, shift)));
    let gain = l_shr(ratio, 20 - shift).min(32767) as i16;
    x.iter_mut().for_each(|x| *x = (l_mult(gain, *x) >> 11) as i16);
}

/// The filter that makes the resonances of the voice clearer
pub(super) struct PostFilter {
    voice: [i16; FRAME + ORDER],
    memory: [i16; ORDER],
    gain: i16,
    last: i16,
}

const FAR: [i16; ORDER] = [22938, 16057, 11240, 7868, 5508, 3856, 2699, 1889, 1322, 925];
const FARTHER: [i16; ORDER] = [24576, 18432, 13824, 10368, 7776, 5832, 4374, 3281, 2461, 1846];
const NEAR: [i16; ORDER] = [18022, 9912, 5451, 2998, 1649, 907, 499, 274, 151, 83];

impl PostFilter {
    pub fn new() -> Self {
        Self { voice: [0; FRAME + ORDER], memory: [0; ORDER], gain: 4096, last: 0 }
    }

    pub fn run(&mut self, mode: Mode, filters: &[Filter; 4], voice: &mut [i16; FRAME]) {
        self.voice[ORDER..].copy_from_slice(voice);
        let (up, down) = if mode >= Mode::Mr102 { (&FAR, &FARTHER) } else { (&NEAR, &FAR) };
        for (sub, (out, filter)) in voice.chunks_exact_mut(SUBFRAME).zip(filters).enumerate() {
            let weigh = |by: &[i16; ORDER]| -> Filter {
                std::array::from_fn(|i| match i {
                    0 => filter[0],
                    _ => ((filter[i] as i32 * by[i - 1] as i32 + 0x4000) >> 15) as i16,
                })
            };
            let (up, down) = (weigh(up), weigh(down));
            let mut x = [0i16; SUBFRAME];
            let plain = &self.voice[sub * SUBFRAME..][..SUBFRAME + ORDER];
            residual(&up, plain, &mut x);

            // How much it leans to the low frequencies, to undo it
            let mut impulse = [0i16; 22];
            impulse[..ORDER + 1].copy_from_slice(&up);
            let impulse = synthesis(&down, &impulse, &[0; ORDER]);
            let sum = |x: &[i16], y: &[i16]| x.iter().zip(y).rev().fold(0i32, |sum, (x, y)| l_mac(sum, *x, *y));
            let whole = (sum(&impulse, &impulse) >> 16) as i16;
            let near = (sum(&impulse[..21], &impulse[1..]) >> 16) as i16;
            let lean = if near <= 0 { 0 } else { div(mult(near, 26214), whole) };
            let last = std::mem::replace(&mut self.last, x[SUBFRAME - 1]);
            for i in (0..SUBFRAME).rev() {
                let before = if i > 0 { x[i - 1] } else { last };
                x[i] = x[i].saturating_sub(mult(lean, before));
            }

            let mut x = synthesis(&down, &x, &self.memory);
            self.memory.copy_from_slice(&x[SUBFRAME - ORDER..]);
            match how_much_louder(energy(&plain[ORDER..]), energy(&x)) {
                None => self.gain = 0,
                Some(gain) => {
                    let gain = mult(round(l_shl(gain >> 1, 9)), 32767 - 29491);
                    for x in &mut x {
                        self.gain = mult(self.gain, 29491).wrapping_add(gain);
                        *x = ((*x as i32 * self.gain as i32) << 1 >> 13) as i16;
                    }
                }
            }
            out.copy_from_slice(&x);
        }
        self.voice.copy_within(FRAME.., 0);
    }
}

/// Takes out what is below the voice
#[derive(Default)]
pub(super) struct HighPass {
    x: [i16; 2],
    y: [i32; 2],
}

impl HighPass {
    pub fn run(&mut self, voice: &mut [i16; FRAME]) {
        for x in voice {
            let feedback = |y: i32, k: i32| {
                let (high, low) = (y >> 16, y >> 1 & 0x7fff);
                (high * k).wrapping_add((low * k) >> 15)
            };
            let mut sum = feedback(self.y[0], 15836).wrapping_add(feedback(self.y[1], -7667));
            sum = sum.wrapping_add(*x as i32 * 7699).wrapping_add(self.x[0] as i32 * -15398);
            sum = l_shl(sum.wrapping_add(self.x[1] as i32 * 7699), 3);
            self.x = [*x, self.x[0]];
            self.y = [sum, self.y[0]];
            *x = round(l_shl(sum, 1));
        }
    }
}
