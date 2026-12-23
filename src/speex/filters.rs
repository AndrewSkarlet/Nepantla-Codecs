// Ported to Rust from libspeex 1.2.1 (filters.c, lsp.c and math_approx.h).
// Copyright 2002-2008 Xiph.org Foundation, Jean-Marc Valin, David Rowe and others. All rights reserved.
// Under their 3-clause BSD licence, which is in LICENSES/Speex.txt

//! The filters of both parts

use std::f64::consts::{FRAC_PI_2, PI};

use super::tables::JOIN;

/// Makes the resonances of a filter wider or narrower
pub(super) fn widen<const N: usize>(gamma: f32, lpc: &[f32; N]) -> [f32; N] {
    let mut gain = 1.0;
    lpc.map(|x| {
        gain *= gamma;
        x * gain
    })
}

/// From the excitation to the voice, in place
pub(super) fn synthesis<const N: usize>(x: &mut [f32], lpc: &[f32; N], memory: &mut [f32; N]) {
    for x in x {
        *x += memory[0];
        for j in 0..N - 1 {
            memory[j] = memory[j + 1] - lpc[j] * *x;
        }
        memory[N - 1] = -lpc[N - 1] * *x;
    }
}

/// Takes out what is below the voice
pub(super) fn high_pass(x: &mut [f32], wide: bool, memory: &mut [f32; 2]) {
    let (poles, zeros) = if wide {
        ([-1.97226, 0.97332], [0.98645, -1.97277, 0.98645])
    } else {
        ([-1.92683, 0.93071], [0.96446, -1.92879, 0.96446])
    };
    for x in x {
        let y = zeros[0] * *x + memory[0];
        memory[0] = memory[1] + zeros[1] * *x - poles[0] * y;
        memory[1] = zeros[2] * *x - poles[1] * y;
        *x = y;
    }
}

pub(super) fn rms(x: &[f32]) -> f32 {
    let mean = x.iter().map(|x| x * x).sum::<f32>() / x.len() as f32;
    (0.1 + mean as f64).sqrt() as f32
}

/// Four by four, as the library does it: some decisions depend on the last bit
pub(super) fn dot(a: &[f32], b: &[f32]) -> f32 {
    let four = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
    a.chunks(4).zip(b.chunks(4)).map(|(a, b)| four(a, b)).sum()
}

/// The line spectral pairs of a subframe, between the ones of two frames. `margin` is the least there is between two
pub(super) fn interpolate<const N: usize>(from: &[f32; N], to: &[f32; N], part: f32, margin: f32) -> [f32; N] {
    let mut lsp: [f32; N] = std::array::from_fn(|i| (1.0 - part) * from[i] + part * to[i]);
    lsp[0] = lsp[0].max(margin);
    lsp[N - 1] = lsp[N - 1].min((PI - margin as f64) as f32);
    for i in 1..N - 1 {
        lsp[i] = lsp[i].max(lsp[i - 1] + margin);
        if lsp[i] > lsp[i + 1] - margin {
            lsp[i] = 0.5 * (lsp[i] + lsp[i + 1] - margin);
        }
    }
    lsp
}

/// The cosine with the precision of the library, from 0 to π
fn cosine(x: f32) -> f32 {
    #[allow(clippy::excessive_precision)]
    let near = |x: f32| 0.9999932946 + x * (-0.4999124376 + x * (0.0414877472 + x * -0.0012712095));
    if (x as f64) < FRAC_PI_2 {
        near(x * x)
    } else {
        let x = (PI - x as f64) as f32;
        -near(x * x)
    }
}

/// From the line spectral pairs to the coefficients of the filter
pub(super) fn lsp_to_lpc<const N: usize>(lsp: &[f32; N]) -> [f32; N] {
    let x = lsp.map(cosine);
    let mut w = [[0.0f32; 4]; N];
    let mut last = [0.0f32; 2];
    let mut lpc = [0.0; N];
    for j in 0..=N {
        let mut a = if j == 0 { 1.0 } else { 0.0 };
        let mut b = a;
        for (w, x) in w.iter_mut().zip(x.chunks_exact(2)) {
            let next = (a - 2.0 * x[0] * w[0] + w[1], b - 2.0 * x[1] * w[2] + w[3]);
            *w = [a, w[0], b, w[2]];
            (a, b) = next;
        }
        if j > 0 {
            lpc[j - 1] = ((a + last[0]) + (b - last[1])) * 0.5;
        }
        last = [a, b];
    }
    lpc
}

/// Two bands of the same number of samples make one with twice as many
#[derive(Clone)]
pub(super) struct Join {
    /// The last samples of each one, the newest at the end
    history: [[f32; 31]; 2],
}

impl Join {
    pub fn new() -> Self {
        Self { history: [[0.0; 31]; 2] }
    }

    /// `x` has the low band in its first half and the high one in the second one
    pub fn run(&mut self, x: &mut [f32]) {
        let half = x.len() / 2;
        let bands: [Vec<f32>; 2] = std::array::from_fn(|i| [&self.history[i], &x[i * half..(i + 1) * half]].concat());
        for (i, out) in x.chunks_exact_mut(2).enumerate() {
            let last = |band: usize| bands[band][i..i + 32].iter().rev();
            let (mut even, mut odd) = (0.0, 0.0);
            for ((h, low), high) in JOIN.chunks_exact(2).zip(last(0)).zip(last(1)) {
                even += h[0] * (low - high);
                odd += h[1] * (low + high);
            }
            out.copy_from_slice(&[2.0 * even, 2.0 * odd]);
        }
        for (history, band) in self.history.iter_mut().zip(&bands) {
            history.copy_from_slice(&band[half..]);
        }
    }
}

/// Numbers that look random
pub(super) struct Random(pub u32);

impl Random {
    pub fn next(&mut self, size: f32) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let one = f32::from_bits(0x3f80_0000 | self.0 & 0x7f_ffff);
        (3.4642 * size as f64 * (one as f64 - 1.5)) as f32
    }
}
