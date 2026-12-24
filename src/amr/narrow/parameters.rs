// Ported to Rust from the AMR-NB decoder of OpenCORE (opencore-amr 0.1.6): bits, pulses, pitch and gains.
// Copyright (C) 1998-2009 PacketVideo; portions (C) 3GPP Organizational Partners. It has changes: it is written again in
// another language. Under the Apache License 2.0, which is in LICENSES/OpenCORE.txt

//! From the parameters of a subframe to its pulses, its pitch and its gains

use super::super::ops::*;
use super::tables::*;
use super::{Mode, SUBFRAME};
use Mode::*;

/// The pulses of a subframe. `subframe` is from 0 to 3
pub(super) fn pulses(mode: Mode, subframe: usize, p: &mut impl FnMut() -> i16) -> [i16; SUBFRAME] {
    let mut code = [0i16; SUBFRAME];
    let mut two_or_more = |places: &[usize], signs: i16| {
        for (i, place) in places.iter().enumerate() {
            code[*place] = if signs >> i & 1 != 0 { 8191 } else { -8192 };
        }
    };
    if mode == Mr102 {
        return eight_pulses(std::array::from_fn(|_| p()));
    }
    if mode == Mr122 {
        return ten_pulses(std::array::from_fn(|_| p()));
    }
    let (index, signs) = (p() as usize, p());
    let part = |from: u32| index >> from & 7;
    match mode {
        Mr475 | Mr515 => {
            let start = 2 * subframe + if index & 64 != 0 { 8 } else { 0 };
            let start = [PULSE_START[start], PULSE_START[start + 1]].map(|x| x as usize);
            two_or_more(&[part(0) * 5 + start[0], part(3) * 5 + start[1]], signs);
        }
        Mr59 => {
            let track = match index >> 4 & 3 {
                3 => 4,
                track => track,
            };
            two_or_more(&[part(1) * 5 + (index & 1) * 2 + 1, part(6) * 5 + track], signs);
        }
        Mr67 => {
            let odd = |bit: u32| (index >> bit & 1) * 2;
            two_or_more(&[part(0) * 5, part(4) * 5 + odd(3) + 1, part(8) * 5 + odd(7) + 2], signs);
        }
        _ => {
            let gray = |from: u32| GRAY[part(from)] as usize * 5;
            two_or_more(&[gray(0), gray(3) + 1, gray(6) + 2, gray(10) + 3 + (index >> 9 & 1)], signs);
        }
    }
    code
}

/// Two in each of five tracks. The second one has the other sign if it goes before
fn ten_pulses(p: [i16; 10]) -> [i16; SUBFRAME] {
    let mut code = [0i16; SUBFRAME];
    for track in 0..5 {
        let place = |p: i16| GRAY[p as usize & 7] as usize * 5 + track;
        let (first, second) = (place(p[track]), place(p[track + 5]));
        let sign = if p[track] >> 3 & 1 == 0 { 4096 } else { -4096 };
        code[first] = sign;
        code[second] += if second < first { -sign } else { sign };
    }
    code
}

/// The same with four tracks, and with the places of several pulses in the same number
fn eight_pulses(p: [i16; 7]) -> [i16; SUBFRAME] {
    let mut places = [0i16; 8];
    let mut three = |p: i16, to: [usize; 3]| {
        let (high, low) = ((p >> 3).min(124), p & 7);
        let (fives, rest) = (high / 25, high % 25);
        places[to[0]] = rest % 5 * 2 + (low & 1);
        places[to[1]] = rest / 5 * 2 + (low >> 1 & 1);
        places[to[2]] = fives * 2 + (low >> 2);
    };
    three(p[4], [0, 4, 1]);
    three(p[5], [2, 6, 5]);
    let high = ((p[6] as i32 >> 2) * 25 + 12) as i16 >> 5;
    let (tens, mut ones) = (high / 5, high % 5);
    if tens & 1 == 1 {
        ones = 4 - ones;
    }
    places[3] = ones * 2 + (p[6] & 1);
    places[7] = tens * 2 + (p[6] >> 1 & 1);

    let mut code = [0i16; SUBFRAME];
    for (track, sign) in p[..4].iter().enumerate() {
        let place = |i: usize| places[i] as usize * 4 + track;
        let (first, second) = (place(track), place(track + 4));
        let sign = if *sign == 0 { 8191 } else { -8191 };
        if let Some(x) = code.get_mut(first) {
            *x = sign;
        }
        if let Some(x) = code.get_mut(second) {
            *x += if second < first { -sign } else { sign };
        }
    }
    code
}

/// How many samples before the pitch is, and thirds or sixths of a sample more. `first`: the pitch does not depend on the
/// last one
pub(super) fn pitch(mode: Mode, index: i16, first: bool, last: i16) -> (i16, i16) {
    if mode == Mr122 {
        return if !first {
            let from = (last - 5).clamp(18, 143 - 9);
            let whole = (index + 5) / 6 - 1;
            (whole + from, index - 3 - whole * 6)
        } else if index < 463 {
            let whole = (index + 5) / 6 + 17;
            (whole, index - whole * 6 + 105)
        } else {
            (index - 368, 0)
        };
    }
    let (below, range) = if mode == Mr795 { (10, 19) } else { (5, 9) };
    let from = (last - below).max(20).min(143 - range);
    if first {
        return if index < 197 {
            let whole = (index + 2) / 3 + 19;
            (whole, index - whole * 3 + 58)
        } else {
            (index - 112, 0)
        };
    }
    if !matches!(mode, Mr475 | Mr515 | Mr59 | Mr67) {
        let whole = (index + 2) / 3 - 1;
        return (whole + from, index - 2 - whole * 3);
    }
    let near = last.min(from + 5).max(from + range - 4);
    match index {
        ..=3 => (near - 5 + index, 0),
        4..=11 => {
            // The first one is negative
            let whole = (index - 5).div_euclid(3) - 1;
            (whole + near, index - 9 - whole * 3)
        }
        _ => (index - 12 + near + 1, 0),
    }
}

/// The energy of the last pulses, from which the one of the next ones is predicted
pub(super) struct Energy {
    pub past: [i16; 4],
    pub past_122: [i16; 4],
}

impl Energy {
    pub fn new() -> Self {
        Self { past: [-14336; 4], past_122: [-2381; 4] }
    }

    /// The gain that these pulses are expected to have, as an exponent and a fraction
    fn predict(&self, mode: Mode, code: &[i16; SUBFRAME]) -> (i16, i16) {
        let sum = code.iter().fold(0i32, |sum, x| sum.wrapping_add((*x as i32 * *x as i32) >> 3));
        let energy = sum.saturating_mul(16);
        if mode == Mr122 {
            let (exponent, fraction) = logarithm((round(energy) as i32).wrapping_mul(26214) << 1);
            let energy = ((exponent as i32 - 30) << 16) + ((fraction as i32) << 1);
            let past = self.past_122.iter().zip([44, 37, 22, 12]);
            let gain = past.fold(783_741i32, |sum, (x, k)| l_mac(sum, *x, k)).saturating_sub(energy);
            let exponent = (gain >> 17) as i16;
            return (exponent, ((gain >> 2) - ((exponent as i32) << 15)) as i16);
        }
        let (exponent, fraction) = logarithm(energy);
        let energy = l_mac(l_mult(exponent, -24660), mult(fraction, -24660), 1);
        let mean = match mode {
            Mr795 => 17062 << 7,
            Mr74 => 32588 << 6,
            Mr67 => 32268 << 6,
            _ => 16678 << 7,
        };
        let sum = l_shl(energy.saturating_add(mean), 10);
        let past = self.past.iter().zip([5571, 4751, 2785, 1556]);
        let gain = (past.fold(sum, |sum, (x, k)| l_mac(sum, *x, k)) >> 16) as i16;
        let gain = l_mult(gain, if mode == Mr74 { 5439 } else { 5443 }) >> 8;
        let exponent = (gain >> 16) as i16;
        (exponent, ((gain >> 1) - ((exponent as i32) << 15)) as i16)
    }

    fn push(&mut self, energy_122: i16, energy: i16) {
        self.past_122.copy_within(..3, 1);
        self.past.copy_within(..3, 1);
        (self.past_122[0], self.past[0]) = (energy_122, energy);
    }

    /// For a frame that was lost
    pub fn push_mean(&mut self) {
        let mean = |x: &[i16; 4]| x.iter().fold(0i16, |sum, x| sum.saturating_add(*x)) >> 2;
        self.push(mean(&self.past_122).max(-2381), mean(&self.past).max(-14336));
    }

    /// The gain of the pulses in the two rates that have it on its own
    pub fn code_gain(&mut self, mode: Mode, index: i16, code: &[i16; SUBFRAME]) -> i16 {
        let (exponent, fraction) = self.predict(mode, code);
        let entry = &CODE_GAIN[(index as usize & 31) * 3..][..3];
        self.push(entry[1], entry[2]);
        if mode == Mr122 {
            let expected = shl(power(exponent, fraction) as i16, 4);
            shl(mult(expected, entry[0]), 1)
        } else {
            let gain = l_mult(entry[0], power(14, fraction) as i16);
            (l_shr(gain, 9i16.wrapping_sub(exponent)) >> 16) as i16
        }
    }

    /// The gains of the pitch and of the pulses in the other ones. `even`: the first one of each two subframes
    pub fn both_gains(&mut self, mode: Mode, index: i16, code: &[i16; SUBFRAME], even: bool) -> (i16, i16) {
        let index = index as usize;
        let (pitch, gain, energy_122, energy);
        if mode == Mr475 {
            let entry = &GAINS_475[index * 4 + if even { 0 } else { 2 }..][..2];
            (pitch, gain) = (entry[0], entry[1]);
            let (exponent, fraction) = logarithm(gain as i32);
            let exponent = exponent - 12;
            energy_122 = ((fraction >> 5) + (fraction >> 4 & 1)).saturating_add(shl(exponent, 10));
            let sum = l_mac(l_mult(exponent, 24660), mult(fraction, 24660), 1);
            energy = round(l_shl(sum, 13));
        } else {
            let high = matches!(mode, Mr102 | Mr74 | Mr67);
            let entry = if high { &GAINS_HIGH[index * 4..][..4] } else { &GAINS_LOW[index * 4..][..4] };
            (pitch, gain, energy_122, energy) = (entry[0], entry[1], entry[2], entry[3]);
        }
        let (exponent, fraction) = self.predict(mode, code);
        let gain = l_mult(gain, power(14, fraction) as i16);
        self.push(energy_122, energy);
        (pitch, (l_shr(gain, 10i16.wrapping_sub(exponent)) >> 16) as i16)
    }
}

/// A gain when the frame is damaged: a little less than the last ones
pub(super) struct LostGain {
    last: [i16; 5],
    past: i16,
    /// The one of the last good frame
    good: i16,
    most: i16,
    /// How much is left after each number of damaged frames
    left: [i16; 7],
}

impl LostGain {
    pub fn pitch() -> Self {
        let left = [32767, 32112, 32112, 26214, 9830, 6553, 6553];
        Self { last: [1640; 5], past: 0, good: 16384, most: 16384, left }
    }

    pub fn code() -> Self {
        let left = [32767, 32112, 32112, 32112, 32112, 32112, 22937];
        Self { last: [1; 5], past: 0, good: 1, most: i16::MAX, left }
    }

    pub fn guess(&self, damaged: usize) -> i16 {
        mult(median(&self.last).min(self.past), self.left[damaged])
    }

    /// Every gain goes through here. After a damaged frame it cannot grow
    pub fn update(&mut self, bad: bool, last_was_bad: bool, gain: i16) -> i16 {
        let mut gain = gain;
        if !bad {
            if last_was_bad {
                gain = gain.min(self.good);
            }
            self.good = gain;
        }
        self.past = gain.min(self.most);
        push(&mut self.last, self.past);
        gain
    }
}
