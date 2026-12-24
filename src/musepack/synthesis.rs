// Ported to Rust from libmpcdec r495 (synth_filter.c).
// Copyright (c) 2005-2009, The Musepack Development Team. All rights reserved.
// Under their 3-clause BSD licence, which is in LICENSES/Musepack.txt

//! From the 32 sub-bands to the samples: the filter of MPEG-1 audio (ISO/IEC 11172-3)

use std::f64::consts::PI;

use super::tables::WINDOW;

/// How many samples later the audio comes out
pub(super) const DELAY: u64 = 481;

pub(super) struct Synthesis {
    /// cos((2k+1)nπ/64), a row for each n
    cosines: [[f32; 16]; 32],
    window: [[f32; 16]; 32],
    /// For each channel, the last 16 groups of 64 values. The newest one is at `at`, and the older ones go after it
    history: [[f32; 1024]; 2],
    at: [usize; 2],
}

impl Synthesis {
    pub fn new() -> Self {
        let cosine = |n: usize, k: usize| (((2 * k + 1) * n) as f64 * PI / 64.0).cos() as f32;
        Self {
            cosines: std::array::from_fn(|n| std::array::from_fn(|k| cosine(n, k))),
            window: WINDOW.map(|row| row.map(|w| w as f32 / 65536.0)),
            history: [[0.0; 1024]; 2],
            at: [0; 2],
        }
    }

    pub fn reset(&mut self) {
        self.history = [[0.0; 1024]; 2];
    }

    /// A sample of each sub-band makes 32 of the channel
    pub fn run(&mut self, channel: usize, bands: &[f32; 32]) -> [f32; 32] {
        let (history, at) = (&mut self.history[channel], &mut self.at[channel]);
        *at = (*at + 1024 - 64) % 1024;
        let sums: [f32; 16] = std::array::from_fn(|k| bands[k] + bands[31 - k]);
        let differences: [f32; 16] = std::array::from_fn(|k| bands[k] - bands[31 - k]);
        let new = &mut history[*at..*at + 64];
        for (n, cosines) in self.cosines.iter().enumerate() {
            let x = if n % 2 == 0 { &sums } else { &differences };
            let x: f32 = cosines.iter().zip(x).map(|(c, x)| c * x).sum();
            // The other half of the 64 is the same with the sign changed
            if n >= 16 {
                new[n - 16] = x;
            } else {
                new[48 + n] = -x;
            }
            if n > 0 {
                new[48 - n] = -x;
            }
        }
        new[16] = 0.0;
        std::array::from_fn(|i| {
            let old = |j: usize| history[(*at + j / 2 * 128 + j % 2 * 96) % 1024 + i];
            self.window[i].iter().enumerate().map(|(j, w)| w * old(j)).sum()
        })
    }
}
