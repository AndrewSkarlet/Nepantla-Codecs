// Ported to Rust from the AMR-WB decoder of OpenCORE (opencore-amr 0.1.6): a frame.
// Copyright (C) 1998-2009 PacketVideo; portions (C) 3GPP Organizational Partners. It has changes: it is written again in
// another language. Under the Apache License 2.0, which is in LICENSES/OpenCORE.txt

//! AMR wideband: voice up to 7 kHz, in frames of 320 samples. Inside, all but the highest part is at 12.8 kHz

mod noise;
mod parameters;
mod spectrum;
mod synthesis;
mod tables;

use self::noise::Noise;
use self::parameters::*;
use self::spectrum::*;
use self::synthesis::{High, Synthesis, OUT};
use self::tables::*;
use super::ops::*;
use super::pauses::State;
use super::Received;

/// What comes out of a frame
pub(super) const FRAME_OUT: usize = 4 * OUT;

const FRAME: usize = 256;
const SUBFRAME: usize = 64;
const ORDER: usize = 16;

/// What the longest pitch needs of the past, with the samples around it
const PAST: usize = 231 + 17;

/// Bytes of each type of frame, after the first one. The last two are for lost frames and for the ones with nothing
pub(super) const SIZES: [Option<usize>; 16] = {
    let mut sizes = [None; 16];
    let known = [17, 23, 32, 36, 40, 46, 50, 58, 60, 5];
    let mut i = 0;
    while i < known.len() {
        sizes[i] = Some(known[i]);
        i += 1;
    }
    (sizes[14], sizes[15]) = (Some(0), Some(0));
    sizes
};

/// How much of the new spectrum each subframe has
const PARTS: [i16; 4] = [14746, 26214, 31457, 32767];

/// A noise that repeats
fn random(seed: &mut i16) -> i16 {
    *seed = (*seed as i32 * 31821 + 13849) as i16;
    *seed
}

pub(super) struct Wide {
    /// The last rate, from 6.60 to 23.85 kbit/s
    rate: usize,
    /// The excitation of the past, the one of this subframe, and a sample more
    excitation: [i16; PAST + SUBFRAME + 1],
    /// How much the excitation is to the left, and how much it could be in the last subframes
    shift: i16,
    room: [i16; 4],
    /// The pairs of the last frame, if it was not of noise
    isp: Option<Isf>,
    isf: Frequencies,
    gains: Gains,
    spread: Spread,
    /// The loudness of the pulses, changing slowly
    slow_gain: i32,
    tilt: i16,
    random: i16,
    /// How many damaged frames there have been, up to 6
    damaged: usize,
    last_was_bad: bool,
    /// Frames where the encoder found no voice
    no_voice: i16,
    noise: Noise,
    synthesis: Synthesis,
}

impl Wide {
    pub fn new() -> Self {
        Self {
            rate: 0,
            excitation: [0; PAST + SUBFRAME + 1],
            shift: 8,
            room: [8; 4],
            isp: None,
            isf: Frequencies::new(),
            gains: Gains::new(),
            spread: Spread::new(),
            slow_gain: 0,
            tilt: 0,
            random: 21845,
            damaged: 0,
            last_was_bad: false,
            no_voice: 0,
            noise: Noise::new(),
            synthesis: Synthesis::new(),
        }
    }

    /// Decodes a frame: its type, whether it is right, and its data, which has the right size
    pub fn decode(&mut self, kind: usize, good: bool, data: &[u8], out: &mut [i16; FRAME_OUT]) {
        let bit = |i: usize| data[i / 8] >> (7 - i % 8) & 1;
        let mut bits = [0u8; 477];
        if let Some(order) = BIT_ORDER.get(kind) {
            order.iter().enumerate().for_each(|(i, to)| bits[*to as usize] = bit(i));
        }
        let received = match kind {
            0..=8 => {
                self.rate = kind;
                [Received::SpeechBad, Received::Speech][good as usize]
            }
            9 if !good => Received::NoiseBad,
            9 if bit(35) == 0 => Received::NoiseFirst,
            9 => Received::NoiseUpdate,
            14 => Received::Lost,
            _ => Received::Nothing,
        };
        let mut bits = bits.iter();
        self.frame(received, |count| bits.by_ref().take(count as usize).fold(0, |all, b| all << 1 | *b as usize), out);
    }

    fn frame(&mut self, received: Received, mut p: impl FnMut(u32) -> usize, out: &mut [i16; FRAME_OUT]) {
        let rate = self.rate;
        let state = self.noise.pauses.next(received, true);
        let lost = matches!(received, Received::Nothing | Received::Lost);
        let bad = lost || received == Received::SpeechBad;
        if state != State::Speech {
            let (isf, noise) = self.noise.run(state, p);
            let filter = isp_to_filter(&isf_to_isp(isf), true);
            for (excitation, out) in noise.chunks_exact(SUBFRAME).zip(out.chunks_exact_mut(OUT)) {
                let excitation = std::array::from_fn(|i| excitation[i]);
                let high = if rate == 8 { High::Read((!bad).then_some(1)) } else { High::Same };
                self.synthesis.run(&filter, &excitation, 0, high, self.no_voice > 0, out);
            }
            // The voice starts again after this
            self.excitation = [0; PAST + SUBFRAME + 1];
            (self.shift, self.room) = (8, [8; 4]);
            self.isp = None;
            self.isf.forget_error();
            self.isf.last = isf;
            self.gains.lag = 64;
            self.spread = Spread::new();
            (self.slow_gain, self.tilt) = (0, 0);
            self.last_was_bad = bad;
            self.noise.pauses.state = state;
            return;
        }

        self.damaged = if bad { (self.damaged + 1).min(6) } else { self.damaged / 2 };
        if self.noise.pauses.state != State::Speech {
            self.damaged = 5;
            self.last_was_bad = self.noise.pauses.state == State::Fading;
        }
        let damage = Damage { bad, lost, last_was_bad: self.last_was_bad, count: self.damaged };
        let voice = p(1) == 1;
        if !bad {
            self.no_voice = if voice { 0 } else { self.no_voice.saturating_add(1) };
        }

        let isf = if bad {
            p(if rate == 0 { 36 } else { 46 });
            self.isf.guess()
        } else {
            self.isf.read(rate == 0, &mut p)
        };
        let isp = isf_to_isp(isf);
        let old = self.isp.replace(isp).unwrap_or(isp);
        let filters: [Filter; 4] = std::array::from_fn(|sub| {
            let part = PARTS[sub];
            let between: Isf = std::array::from_fn(|i| round(l_mac(l_mult(old[i], 32767 - part + 1), isp[i], part)));
            isp_to_filter(if sub == 3 { &isp } else { &between }, false)
        });
        let old_isf = std::mem::replace(&mut self.isf.last, isf);
        let change = isf[..ORDER - 1].iter().zip(&old_isf).fold(0, |sum, (a, b)| {
            let x = a.saturating_sub(*b);
            l_mac(sum, x, x)
        });
        let steady = shl(20480 - mult((l_shl(change, 8) >> 16) as i16, 26214), 1).max(0);

        let mut first_lag = 0;
        for (sub, out) in out.chunks_exact_mut(OUT).enumerate() {
            let first = sub == 0 || sub == 2 && rate > 0;
            let (mut lag, mut part) = read_lag(rate, first, &mut first_lag, &mut p);
            if bad {
                (lag, part) = (self.gains.guess_lag(lag, lost), 0);
            }
            self.excitation.copy_within(SUBFRAME..PAST + SUBFRAME, 0);
            self.repeat(lag, part);
            if !lost && (rate <= 1 || p(1) == 0) {
                // Without the highest part
                let x: [i16; SUBFRAME + 2] = std::array::from_fn(|i| self.excitation[PAST - 1 + i]);
                for (out, x) in self.excitation[PAST..].iter_mut().zip(x.windows(3)) {
                    *out = round(((x[0] as i32 + x[2] as i32) * 5898 + x[1] as i32 * 20972) << 1);
                }
            }

            let mut code =
                if lost { std::array::from_fn(|_| random(&mut self.random) >> 3) } else { pulses(rate, &mut p) };
            for i in (1..SUBFRAME).rev() {
                code[i] = round(l_msu((code[i] as i32) << 16, code[i - 1], self.tilt));
            }
            let far = (lag + (part > 2) as i16) as usize;
            for i in far..SUBFRAME {
                code[i] = round(l_mac((code[i] as i32) << 16, code[i - far], 27853));
            }
            let entry = if rate <= 1 { &GAINS_6[2 * p(6)..][..2] } else { &GAINS_7[2 * p(7)..][..2] };
            let (pitch_gain, code_gain) = self.gains.read(damage, entry, &code, self.no_voice);
            if !bad {
                self.gains.push_lag(lag);
            }

            // As much to the left as there is room for
            let room = self.room.iter().fold(8, |least, x| least.min(*x));
            let mut shift = 0;
            while code_gain << shift < 1 << 27 && shift < room {
                shift += 1;
            }
            let gain = round(code_gain << shift);
            let by = shift - std::mem::replace(&mut self.shift, shift);
            self.excitation[..PAST + SUBFRAME].iter_mut().for_each(|x| *x = scale(*x, by));
            let now = &mut self.excitation[PAST..PAST + SUBFRAME];
            let mut heard: [i16; SUBFRAME] = std::array::from_fn(|i| now[i]);
            let small = heard.map(|x| if x == i16::MAX { x >> 3 } else { ((x as i32 + 4) >> 3) as i16 });
            let sharpness = if rate <= 1 { shl(pitch_gain, 1) } else { 0 };
            let voiced = how_voiced(&small, pitch_gain, &code, gain);
            self.tilt = (voiced >> 2) + 8192;

            let add =
                |code: i16, gain: i16, x: i16| round(l_shl(l_mac(l_shl(l_mult(code, gain), 5), x, pitch_gain), 1));
            let mut most = 1;
            for (x, code) in now.iter_mut().zip(&code) {
                *x = add(*code, gain, *x);
                most |= x.saturating_abs();
            }
            self.room = [norm16(most) + shift - 1, self.room[0], self.room[1], self.room[2]];

            // From here on, only for what is heard: the noise behind the voice more even, and the voice clearer
            self.spread.run(&mut code, (code_gain >> 16) as i16, pitch_gain, rate.min(2));
            let much = mult(steady, 16384 - (voiced >> 1));
            let slow = if code_gain < self.slow_gain {
                code_gain.wrapping_add(by_16(code_gain, 6226) << 1).min(self.slow_gain)
            } else {
                (by_16(code_gain, 27536) << 1).max(self.slow_gain)
            };
            self.slow_gain = slow;
            let gain = (by_16(code_gain, 32767 - much) << 1).saturating_add(by_16(slow, much) << 1);
            let gain = round(l_shl(gain, shift));
            let lean = (voiced >> 3) + 4096;
            for (i, x) in heard.iter_mut().enumerate() {
                let before = if i > 0 { code[i - 1] } else { 0 };
                let after = if i < SUBFRAME - 1 { code[i + 1] } else { 0 };
                let pulse = round(l_msu((code[i] as i32) << 16, after.wrapping_add(before), lean));
                *x = add(pulse, gain, *x);
            }
            if sharpness > 16384 {
                let clearer = std::array::from_fn(|i| {
                    round(l_mult(mult(small[i], sharpness), pitch_gain) >> 1).saturating_add(heard[i])
                });
                heard = as_loud_as(&heard, clearer);
            }

            let high_isf = between(&old_isf, &isf, PARTS[sub]);
            let high = match rate {
                0 => High::Extrapolated(&high_isf),
                8 => {
                    let gain = p(4);
                    High::Read((!bad).then_some(gain))
                }
                _ => High::Same,
            };
            if rate > 0 {
                self.synthesis.forget_high();
            }
            self.synthesis.run(&filters[sub], &heard, shift, high, self.no_voice > 0, out);
        }

        let frame = &self.excitation[PAST + SUBFRAME - FRAME..PAST + SUBFRAME];
        self.noise.remember(&isf, frame.iter().map(|x| scale(*x, -self.shift)));
        self.noise.pauses.state = State::Speech;
        self.last_was_bad = bad;
    }

    /// The excitation from the one of a pitch before, in quarters of a sample
    fn repeat(&mut self, lag: i16, part: i16) {
        let from = PAST - lag as usize - (part > 0) as usize - 15;
        let row = if part > 0 { part as usize - 1 } else { 3 };
        let taps = &BETWEEN[row * 32..][..32];
        for i in 0..SUBFRAME + 1 {
            let x = &self.excitation[from + i..][..32];
            let sum = x.iter().zip(taps).fold(0x2000i32, |sum, (x, k)| sum.wrapping_add(*x as i32 * *k as i32));
            self.excitation[PAST + i] = (sum >> 14) as i16;
        }
    }
}

/// The pitch, and its quarters of a sample. The first one of a frame or of a half has all its bits, and the next ones are
/// near it, from `least` on
fn read_lag(rate: usize, first: bool, least: &mut i16, mut p: impl FnMut(u32) -> usize) -> (i16, i16) {
    let (lag, part) = match (rate <= 1, first) {
        (true, false) => {
            let x = p(5) as i16;
            return (*least + (x >> 1), (x & 1) * 2);
        }
        (false, false) => {
            let x = p(6) as i16;
            return (*least + (x >> 2), x & 3);
        }
        (true, true) => match p(8) as i16 {
            x @ ..=115 => (34 + (x >> 1), (x & 1) * 2),
            x => (x - 24, 0),
        },
        (false, true) => match p(9) as i16 {
            x @ ..=375 => (34 + (x >> 2), x & 3),
            x @ ..=439 => (128 + ((x - 376) >> 1), (x & 1) * 2),
            x => (x - 280, 0),
        },
    };
    *least = (lag - 8).clamp(34, 231 - 15);
    (lag, part)
}

fn scale(x: i16, by: i16) -> i16 {
    if by < 0 {
        x.saturating_add(1 << (-by - 1)) >> -by
    } else {
        shl(x, by)
    }
}

/// From -32768, only pulses, to 32767, only pitch
fn how_voiced(excitation: &[i16; SUBFRAME], pitch_gain: i16, code: &[i16; SUBFRAME], code_gain: i16) -> i16 {
    let (pitch, mut a) = energy(excitation);
    let square = l_mult(pitch_gain, pitch_gain);
    let shift = if square == 0 { 27 } else { norm(square) };
    let pitch = mult((pitch >> 16) as i16, ((square << shift) >> 16) as i16);
    a += 6 - shift - 10;
    let (pulses, mut b) = energy(code);
    let shift = if code_gain == 0 { 11 } else { norm16(code_gain) };
    let gain = shl(code_gain, shift);
    let pulses = mult((pulses >> 16) as i16, mult(gain, gain));
    b -= 2 * shift;
    let (pitch, pulses) = (pitch >> (1 + (b - a).max(0)).min(15), pulses >> (1 + (a - b).max(0)).min(15));
    let (difference, sum) = (pitch - pulses, pitch.saturating_add(pulses + 1));
    if difference < 0 {
        -div(-difference, sum)
    } else {
        div(difference, sum)
    }
}

/// Makes `x` as loud as `like`
fn as_loud_as(like: &[i16; SUBFRAME], x: [i16; SUBFRAME]) -> [i16; SUBFRAME] {
    let energy = |x: &[i16]| x.iter().fold(0, |sum, x| l_mac(sum, x >> 2, x >> 2));
    match how_much_louder(energy(like), energy(&x)) {
        Some(gain) => {
            let gain = round(l_shl(gain, 9));
            x.map(|x| ((x as i32 * gain as i32) >> 13).clamp(-32768, 32767) as i16)
        }
        None => x,
    }
}
