// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! From the 32 sub-bands to the samples (C.3.6), and the LFE (C.3.7)

use std::f64::consts::PI;

use super::tables::{LFE_128_FILTER, LFE_64_FILTER, OTHER_FILTER, PERFECT_FILTER};

/// The cosines that all the channels share
pub(super) struct Synthesis {
    /// cos((2i+1)(2k+1)π/64) and cos(i(2k+1)π/32), a row for each k
    sums: [[f32; 16]; 16],
    differences: [[f32; 16]; 16],
    /// 0.25/(2·cos((2k+1)π/128)) and -0.25/(2·sin((2k+1)π/128))
    low: [f32; 16],
    high: [f32; 16],
}

/// What a channel keeps from the samples before
#[derive(Clone)]
pub(super) struct SynthesisState {
    /// The last 16 groups of 32 values. The newest one is at `at`, and the older ones go after it
    x: [f32; 512],
    at: usize,
    half: [f32; 32],
}

impl Default for SynthesisState {
    fn default() -> Self {
        Self { x: [0.0; 512], at: 0, half: [0.0; 32] }
    }
}

impl Synthesis {
    pub fn new() -> Self {
        let odd = |k: usize| (2 * k + 1) as f64;
        Self {
            sums: std::array::from_fn(|k| std::array::from_fn(|i| (odd(i) * odd(k) * PI / 64.0).cos() as f32)),
            differences: std::array::from_fn(|k| std::array::from_fn(|i| (i as f64 * odd(k) * PI / 32.0).cos() as f32)),
            low: std::array::from_fn(|k| (0.25 / (2.0 * (odd(k) * PI / 128.0).cos())) as f32),
            high: std::array::from_fn(|k| (-0.25 / (2.0 * (odd(k) * PI / 128.0).sin())) as f32),
        }
    }

    /// A sample of each sub-band makes 32 of the channel
    pub fn run(&self, bands: &[f32; 32], perfect: bool, state: &mut SynthesisState, out: &mut Vec<f32>) {
        let filter = if perfect { &PERFECT_FILTER } else { &OTHER_FILTER };
        state.at = (state.at + 480) % 512;
        let pairs: [f32; 16] = std::array::from_fn(|i| bands[2 * i] + bands[2 * i + 1]);
        let shifted: [f32; 16] = std::array::from_fn(|i| bands[2 * i] + if i > 0 { bands[2 * i - 1] } else { 0.0 });
        let dot = |a: &[f32; 16], b: &[f32; 16]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
        for k in 0..16 {
            let (a, b) = (dot(&pairs, &self.sums[k]), dot(&shifted, &self.differences[k]));
            state.x[state.at + k] = self.low[k] * (a + b);
            state.x[state.at + 31 - k] = self.high[k] * (a - b);
        }
        let mut now = std::mem::take(&mut state.half);
        for j in (0..512).step_by(64) {
            // Each group of 32 is whole in the ring
            let from = (state.at + j) % 512;
            let x = &state.x[from..from + 32];
            let (first, second) = filter[j..j + 64].split_at(32);
            for i in 0..32 {
                now[i] += first[i] * (x[i] - x[31 - i]);
                state.half[i] -= second[i] * (x[i] + x[31 - i]);
            }
        }
        out.extend(now);
    }
}

/// The LFE has a sample for each 64 or 128 of the other channels
#[derive(Clone, Default)]
pub(super) struct Lfe {
    /// The last ones, the newest first
    history: [f32; 8],
}

impl Lfe {
    /// `each`: samples of the LFE for each 256, 2 or 4
    pub fn run(&mut self, sample: f32, each: u8, out: &mut Vec<f32>) {
        let (filter, length) = if each == 1 { (&LFE_128_FILTER, 128) } else { (&LFE_64_FILTER, 64) };
        self.history.rotate_right(1);
        self.history[0] = sample;
        out.extend(
            (0..length).map(|k| filter[k..].iter().step_by(length).zip(&self.history).map(|(c, x)| c * x).sum::<f32>()),
        );
    }
}
