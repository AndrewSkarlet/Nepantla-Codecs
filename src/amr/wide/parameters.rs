// Ported to Rust from the AMR-WB decoder of OpenCORE (opencore-amr 0.1.6): the pulses and the gains.
// Copyright (C) 1998-2009 PacketVideo; portions (C) 3GPP Organizational Partners. It has changes: it is written again in
// another language. Under the Apache License 2.0, which is in LICENSES/OpenCORE.txt

//! The pulses, the pitch and the gains

use super::super::ops::*;
use super::tables::*;
use super::{random, SUBFRAME};

/// The bits of the pulses of each of the four tracks, in two parts, and how many of them there are
const PULSES: [[(u32, u32, u32); 4]; 9] = {
    const FIVE: (u32, u32, u32) = (10, 10, 5);
    const FOUR: (u32, u32, u32) = (2, 14, 4);
    const THREE: (u32, u32, u32) = (13, 0, 3);
    const TWO: (u32, u32, u32) = (9, 0, 2);
    [
        [(0, 0, 0); 4],
        [(5, 0, 1); 4],
        [TWO; 4],
        [THREE, THREE, TWO, TWO],
        [THREE; 4],
        [FOUR; 4],
        [FIVE, FIVE, FOUR, FOUR],
        [(11, 11, 6); 4],
        [(11, 11, 6); 4],
    ]
};

pub(super) fn pulses(rate: usize, mut p: impl FnMut(u32) -> usize) -> [i16; SUBFRAME] {
    let mut code = [0i16; SUBFRAME];
    if rate == 0 {
        // Two tracks, with one in each
        let index = p(12);
        code[index >> 5 & 0x3e] = if index >> 11 == 0 { 512 } else { -512 };
        code[(index & 31) << 1 | 1] = if index & 32 == 0 { 512 } else { -512 };
        return code;
    }
    let first = PULSES[rate].map(|(bits, _, _)| p(bits));
    for (track, (_, bits, count)) in PULSES[rate].into_iter().enumerate() {
        let index = first[track] << bits | p(bits);
        // The highest bit of a place is its sign
        let mut put = |place: usize| code[(place & 15) * 4 + track] += if place & 16 == 0 { 512 } else { -512 };
        [one, two, three, four, five, six][count as usize - 1](index, 4, 0, &mut put);
    }
    code
}

type Put<'a> = &'a mut dyn FnMut(usize);

// Each one of these gets some pulses out of a number, with `n` bits for each place

fn one(index: usize, n: usize, from: usize, put: Put) {
    put((index & ((1 << n) - 1)) + from + (index >> n & 1) * 16);
}

fn two(index: usize, n: usize, from: usize, put: Put) {
    let mask = (1 << n) - 1;
    let (a, b) = ((index >> n & mask) + from, (index & mask) + from);
    let sign = (index >> (2 * n) & 1) * 16;
    // The order says if they have the same sign
    put(a + sign);
    put(b + if b < a { 16 - sign } else { sign });
}

/// Two in one of the halves, and `rest` anywhere
fn two_in_a_half(index: usize, n: usize, from: usize, put: Put, rest: fn(usize, usize, usize, Put)) {
    let half = (index >> (2 * n - 1) & 1) << (n - 1);
    two(index, n - 1, from + half, put);
    rest(index >> (2 * n), n, from, put);
}

fn three(index: usize, n: usize, from: usize, put: Put) {
    two_in_a_half(index, n, from, put, one);
}

fn four(index: usize, n: usize, from: usize, put: Put) {
    let m = n - 1;
    let second = from + (1 << m);
    match index >> (4 * n - 2) & 3 {
        0 => two_in_a_half(index, m, if index >> (4 * m + 1) & 1 == 0 { from } else { second }, put, two),
        1 => {
            one(index >> (3 * m + 1), m, from, put);
            three(index, m, second, put);
        }
        2 => {
            two(index >> (2 * m + 1), m, from, put);
            two(index, m, second, put);
        }
        _ => {
            three(index >> (m + 1), m, from, put);
            one(index, m, second, put);
        }
    }
}

fn five(index: usize, n: usize, from: usize, put: Put) {
    let half = (index >> (5 * n - 1) & 1) << (n - 1);
    three(index >> (2 * n + 1), n - 1, from + half, put);
    two(index, n, from, put);
}

fn six(index: usize, n: usize, from: usize, put: Put) {
    let m = n - 1;
    let second = from + (1 << m);
    let (a, b) = if index >> (6 * n - 5) & 1 == 0 { (from, second) } else { (second, from) };
    match index >> (6 * n - 4) & 3 {
        0 => {
            five(index >> n, m, a, put);
            one(index, m, a, put);
        }
        1 => {
            five(index >> n, m, a, put);
            one(index, m, b, put);
        }
        2 => {
            four(index >> (2 * m + 1), m, a, put);
            two(index, m, b, put);
        }
        _ => {
            three(index >> (3 * m + 1), m, from, put);
            three(index, m, second, put);
        }
    }
}

/// The energy, as much to the left as it can be, and its exponent
pub(super) fn energy(x: &[i16]) -> (i32, i16) {
    let sum = x.iter().fold(1, |sum, x| l_mac(sum, *x, *x));
    let shift = norm(sum);
    (sum << shift, 30 - shift)
}

/// The gains of the past, for guessing the ones that come and the ones that are lost
pub(super) struct Gains {
    energies: [i16; 4],
    last: i16,
    pitch: [i16; 5],
    code: [i16; 5],
    /// Only the ones that came right
    right: [i16; 5],
    lags: [i16; 5],
    pub lag: i16,
    random: i16,
}

/// How a frame came
#[derive(Clone, Copy)]
pub(super) struct Damage {
    pub bad: bool,
    /// Nothing of it can be used
    pub lost: bool,
    pub last_was_bad: bool,
    /// How many damaged ones there have been, up to 6
    pub count: usize,
}

impl Gains {
    pub fn new() -> Self {
        Self {
            energies: [-14336; 4],
            last: 0,
            pitch: [0; 5],
            code: [0; 5],
            right: [0; 5],
            lags: [64; 5],
            lag: 64,
            random: 21845,
        }
    }

    /// The one of the pitch and the one of the pulses
    pub fn read(&mut self, damage: Damage, entry: &[i16], code: &[i16; SUBFRAME], no_voice: i16) -> (i16, i32) {
        let (sum, exponent) = energy(code);
        let (root, exponent) = inverse_root_normal(sum, exponent - 24);
        let of_code = (l_shl(root, exponent - 3) >> 16) as i16;

        if damage.bad {
            const PITCH: [[i16; 7]; 2] =
                [[32767, 32113, 31457, 24576, 7537, 1638, 328], [32767, 31130, 29491, 24576, 7537, 1638, 328]];
            const CODE: [[i16; 7]; 2] =
                [[32767, 32113, 32113, 32113, 32113, 32113, 22938], [32767, 16384, 8192, 8192, 8192, 4915, 3277]];
            let lost = damage.lost as usize;
            let last = median(&self.pitch).min(15565);
            let mut gain = median(&self.code);
            if no_voice <= 2 {
                gain = mult(CODE[lost][damage.count], gain);
            }
            let sum: i32 = self.energies.iter().map(|x| *x as i32).sum();
            // Here the original does something else, and so with the gains of the past, which it does not move: a lost
            // frame was almost silent. This is what 3GPP TS 26.191 says
            self.energies.copy_within(..3, 1);
            self.energies[0] = ((sum >> 2) - 3072).max(-14336) as i16;
            push(&mut self.code, gain);
            push(&mut self.pitch, last);
            return (mult(PITCH[lost][damage.count], last), l_mult(gain, of_code));
        }

        let expected = [4096, 3277, 2458, 1638];
        let sum = expected.iter().zip(&self.energies).fold(30 << 24, |sum, (a, b)| l_mac(sum, *a, *b));
        let level = ((sum >> 16) * 5443) >> 7;
        let base = power(14, (level >> 1 & 0x7fff) as i16) as i16;
        let mut gain = l_shl(l_mult(entry[1], base), (level >> 16) as i16 - 14 + 4);
        if damage.last_was_bad {
            let most = l_mult(self.last, 5120);
            if gain > most && gain > 6553600 {
                gain = most;
            }
        }
        self.last = round(l_shl(gain, 3));
        push(&mut self.code, self.last);
        push(&mut self.pitch, entry[0]);
        push(&mut self.right, entry[0]);
        self.energies.copy_within(..3, 1);
        let (exponent, fraction) = logarithm(entry[1] as i32);
        self.energies[0] = (by_32((exponent - 11) as i32, fraction as i32, 24660) >> 3) as i16;
        (entry[0], l_shl(by_32(gain >> 16, gain >> 1 & 0x7fff, of_code as i32), 3))
    }

    pub fn push_lag(&mut self, lag: i16) {
        self.lags.copy_within(..4, 1);
        (self.lags[0], self.lag) = (lag, lag);
    }

    /// The pitch of a damaged frame. `read`: what the frame says
    pub fn guess_lag(&mut self, read: i16, lost: bool) -> i16 {
        let mut sorted = self.lags;
        sorted.sort_unstable();
        let (least, most) = (sorted[0], sorted[4]);
        let spread = most - least;
        let lowest = self.right.iter().copied().min().unwrap_or(0);
        let last = self.right[4];
        let clear = last > 8192 && self.right[3] > 8192;
        let between = read > least && read < most;
        if !lost {
            let mean = mult(self.lags.iter().sum(), 6554);
            let near = read - self.lags[0];
            if spread < 10 && read > least - 5 && read - most < 5
                || clear && near > -10 && near < 10
                || lowest < 6554 && last == lowest && between
                || spread < 70 && between
                || read > mean && read < most
            {
                return read;
            }
        }
        let guess = if lowest > 8192 && spread < 10 {
            if lost {
                self.lag
            } else {
                self.lags[0]
            }
        } else if clear {
            self.lags[0]
        } else {
            let far = (sorted[4] - sorted[2]).min(40) >> 1;
            mult(sorted[2] + sorted[3] + sorted[4], 10923).saturating_add(mult(far, random(&mut self.random)))
        };
        guess.max(least).min(most)
    }
}

fn by_32(high: i32, low: i32, by: i32) -> i32 {
    (high * by + ((low * by) >> 15)) << 1
}

/// Spreads the pulses when there are few of them and the voice has no clear pitch
pub(super) struct Spread {
    state: usize,
    gain: i16,
    pitch_gains: [i16; 6],
}

impl Spread {
    pub fn new() -> Self {
        Self { state: 0, gain: 0, pitch_gains: [0; 6] }
    }

    /// `less`: the higher rates need it less
    pub fn run(&mut self, code: &mut [i16; SUBFRAME], gain: i16, pitch_gain: i16, less: usize) {
        let mut state = match pitch_gain {
            14746.. => 2,
            9830.. => 1,
            _ => 0,
        };
        self.pitch_gains.copy_within(..5, 1);
        self.pitch_gains[0] = pitch_gain;
        if gain.saturating_sub(self.gain) > shl(self.gain, 1) {
            state = 2.min(state + 1);
        } else {
            if self.pitch_gains.iter().filter(|g| **g < 9830).count() > 2 {
                state = 0;
            }
            if state > self.state + 1 {
                state -= 1;
            }
        }
        (self.state, self.gain) = (state, gain);
        let shape = match state + less {
            0 => &SPREAD_LOW,
            1 => &SPREAD_MIDDLE,
            _ => return,
        };
        // What goes over the end is added at the start, later
        let mut spread = [0i16; 2 * SUBFRAME];
        for (place, pulse) in code.iter().enumerate().filter(|p| *p.1 != 0) {
            for (to, x) in spread[place..].iter_mut().zip(shape) {
                *to = to.saturating_add(((*pulse as i32 * *x as i32 + 0x4000) >> 15) as i16);
            }
        }
        *code = std::array::from_fn(|i| spread[i].saturating_add(spread[i + SUBFRAME]));
    }
}
