// Ported to Rust from the AMR-WB decoder of OpenCORE (opencore-amr 0.1.6): from the excitation to the voice.
// Copyright (C) 1998-2009 PacketVideo; portions (C) 3GPP Organizational Partners. It has changes: it is written again in
// another language. Under the Apache License 2.0, which is in LICENSES/OpenCORE.txt

//! From the excitation to the voice, and what is over 6.4 kHz, which is made out of noise

use super::super::ops::*;
use super::parameters::energy;
use super::spectrum::*;
use super::tables::*;
use super::{random, FRAME, ORDER, SUBFRAME};

/// The samples of a subframe at 16 kHz
pub(super) const OUT: usize = FRAME * 5 / 4 / 4;

pub(super) struct Synthesis {
    /// The last samples, with 16 bits and 12 more
    memory: [(i16, i16); ORDER],
    last: i16,
    low_cut: HighPass,
    /// Another one, at 400 Hz
    lean_cut: HighPass,
    before: [i16; 24],
    random: i16,
    high: [i16; HIGH_ORDER],
    band: [i16; 30],
    top: [i16; 30],
}

/// What is over 6.4 kHz
pub(super) enum High<'a> {
    /// At the lowest rate the filter goes on like the one below
    Extrapolated(&'a Isf),
    Same,
    /// The highest rate says how loud it is, if the frame is right
    Read(Option<usize>),
}

impl Synthesis {
    pub fn new() -> Self {
        Self {
            memory: [(0, 0); ORDER],
            last: 0,
            low_cut: HighPass::default(),
            lean_cut: HighPass::default(),
            before: [0; 24],
            random: 21845,
            high: [0; HIGH_ORDER],
            band: [0; 30],
            top: [0; 30],
        }
    }

    /// The first samples of the long filter are not in the other ones
    pub fn forget_high(&mut self) {
        self.high[..HIGH_ORDER - ORDER].fill(0);
    }

    /// `shift`: how much the excitation is to the left
    pub fn run(
        &mut self,
        filter: &Filter,
        excitation: &[i16; SUBFRAME],
        shift: i16,
        high: High,
        no_voice: bool,
        out: &mut [i16],
    ) {
        let mut all = [(0i16, 0i16); ORDER + SUBFRAME];
        all[..ORDER].copy_from_slice(&self.memory);
        let mut voice = [0i16; SUBFRAME];
        for n in 0..SUBFRAME {
            let (mut a, mut b) = (0i32, 0i32);
            for (k, (high, low)) in filter[1..].iter().zip(all[n..n + ORDER].iter().rev()) {
                a = a.wrapping_add(*high as i32 * *k as i32);
                b = b.wrapping_add(*low as i32 * *k as i32);
            }
            let x = (b.wrapping_neg() >> 11).wrapping_add((excitation[n] as i32) << (9 - shift));
            let x = l_shl(x.wrapping_sub(a << 1), 3);
            all[ORDER + n] = ((x >> 16) as i16, (x >> 4 & 0xfff) as i16);
            // The encoder made the high frequencies louder
            let x = l_shl(x & !0xf, 3).wrapping_add(self.last as i32 * 22282);
            self.last = round(l_shl(x, 1));
            voice[n] = self.last;
        }
        self.memory.copy_from_slice(&all[SUBFRAME..]);
        for x in &mut voice {
            let (low, high) = self.low_cut.sums(*x, [16211, -8021], [32422, -16042], [8106, -16212]);
            *x = round(l_shl(self.low_cut.keep((low >> 14).wrapping_add(high) << 2), 1));
        }
        self.resample(&voice, out);

        // The noise is as loud as the excitation, and louder if the voice has more of the high frequencies
        let mut noise: [i16; OUT] = std::array::from_fn(|_| random(&mut self.random) >> 3);
        let (like, like_exponent) = energy(&excitation.map(|x| x.saturating_add(4) >> 3));
        let (of_noise, mut exponent) = energy(&noise);
        let (like, mut of_noise) = ((like >> 16) as i16, (of_noise >> 16) as i16);
        if of_noise > like {
            of_noise >>= 1;
            exponent += 1;
        }
        exponent -= like_exponent - 2 * (shift - 3);
        let (root, exponent) = inverse_root_normal((div(of_noise, like) as i32) << 16, exponent);
        let gain = (l_shl(root, exponent + 1) >> 16) as i16;
        noise = noise.map(|x| ((x as i32 * gain as i32) >> 15) as i16);

        for x in &mut voice {
            let (low, high) = self.lean_cut.sums(*x, [29280, -14160], [29280, -14160], [915, -1830]);
            *x = round(self.lean_cut.keep((low >> 13).wrapping_add(high << 2)));
        }
        let whole = voice.iter().fold(1, |sum, x| l_mac(sum, *x, *x));
        let near = voice.windows(2).fold(1, |sum, x| l_mac(sum, x[1], x[0]));
        let up = norm(whole);
        let lean = div((((near << up) >> 16) as i16).max(0), ((whole << up) >> 16) as i16);
        let mut much = 32767 - lean;
        if no_voice {
            much = shl(mult(much, 20480), 1);
        }
        let much = much.max(3277);
        noise = match high {
            High::Read(Some(i)) => noise.map(|x| mult(x, HIGH_GAIN[i]).saturating_mul(2)),
            _ => noise.map(|x| mult(x, much)),
        };
        match high {
            High::Extrapolated(isf) => {
                let filter: [i16; HIGH_ORDER + 1] = isp_to_filter(&extrapolate(isf), false);
                filter_noise(&weigh(&filter, 29491), &mut noise, &mut self.high);
            }
            _ => {
                filter_noise(&weigh(filter, 19661), &mut noise, &mut self.high[HIGH_ORDER - ORDER..]);
            }
        }
        fir(&BAND_PASS, 2, &mut noise, &mut self.band);
        if let High::Read(_) = high {
            fir(&LOW_PASS, 0, &mut noise, &mut self.top);
        }
        for (out, x) in out.iter_mut().zip(&noise) {
            *out = out.saturating_add(*x);
        }
    }

    /// Five samples for each four
    fn resample(&mut self, voice: &[i16; SUBFRAME], out: &mut [i16]) {
        let mut x = [0i16; 24 + SUBFRAME];
        x[..24].copy_from_slice(&self.before);
        x[24..].copy_from_slice(voice);
        for (j, out) in out.iter_mut().enumerate() {
            let i = j * 4 / 5;
            *out = match j % 5 {
                0 => x[i + 12],
                part => {
                    let k = &FIVE_FOR_FOUR[(part - 1) * 24..part * 24];
                    let sum = x[i + 1..].iter().zip(k).fold(0x2000i32, |sum, (x, k)| sum + *x as i32 * *k as i32);
                    (l_shl(sum, 2) >> 16) as i16
                }
            };
        }
        self.before.copy_from_slice(&x[SUBFRAME..]);
    }
}

/// Takes out what is below a frequency
#[derive(Default)]
struct HighPass {
    x: [i16; 2],
    y: [i32; 2],
}

impl HighPass {
    /// What comes from the lowest bits of the past, and all the rest
    fn sums(&mut self, x: i16, low: [i32; 2], high: [i32; 2], of_x: [i32; 2]) -> (i32, i32) {
        let feedback =
            |k: [i32; 2], part: fn(i32) -> i32| (part(self.y[0]) * k[0]).wrapping_add(part(self.y[1]) * k[1]);
        let low = feedback(low, |y| y >> 1 & 0x7fff).wrapping_add(0x2000);
        let past = (self.x[1] as i32 * of_x[0]).wrapping_add(self.x[0] as i32 * of_x[1]);
        let high = feedback(high, |y| y >> 16).wrapping_add(past).wrapping_add(x as i32 * of_x[0]);
        self.x = [x, self.x[0]];
        (low, high)
    }

    fn keep(&mut self, y: i32) -> i32 {
        self.y = [y, self.y[0]];
        y
    }
}

fn filter_noise<const N: usize>(filter: &[i16; N], noise: &mut [i16; OUT], memory: &mut [i16]) {
    let mut all = [0i16; HIGH_ORDER + OUT];
    let order = N - 1;
    all[..order].copy_from_slice(memory);
    for (n, x) in noise.iter_mut().enumerate() {
        let past = filter[1..].iter().zip(all[n..n + order].iter().rev());
        let sum = past.fold((*x as i32) << 11, |sum, (k, y)| sum.wrapping_sub(*k as i32 * *y as i32));
        *x = round(l_shl(sum, 4));
        all[n + order] = *x;
    }
    memory.copy_from_slice(&all[OUT..OUT + order]);
}

fn fir(taps: &[i16; 31], down: u32, x: &mut [i16; OUT], memory: &mut [i16; 30]) {
    let mut all = [0i16; 30 + OUT];
    all[..30].copy_from_slice(memory);
    all[30..].copy_from_slice(&x.map(|x| x >> down));
    for (x, past) in x.iter_mut().zip(all.windows(31)) {
        *x =
            (past.iter().zip(taps).fold(0x4000i32, |sum, (x, k)| sum.wrapping_add(*x as i32 * *k as i32)) >> 15) as i16;
    }
    memory.copy_from_slice(&all[OUT..]);
}
