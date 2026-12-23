// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! From frequency to time (6.9.4): one transform of 512 samples, or two of 256

use std::f64::consts::PI;

use crate::mdct::{bessel_i0, Complex, Ifft};

pub(super) struct Transform {
    long: Half,
    short: Half,
    /// The rising half of the window
    window: [f32; 256],
}

/// The FFT of a transform and the turns before and after it
struct Half {
    ifft: Ifft,
    turns: Vec<Complex>,
}

impl Half {
    /// `n` is a quarter of the length of the transform
    fn new(n: usize) -> Self {
        let turn = |k: usize| {
            let (sin, cos) = (2.0 * PI * (8 * k + 1) as f64 / (32 * n) as f64).sin_cos();
            Complex { re: -cos as f32, im: -sin as f32 }
        };
        Self { ifft: Ifft::new(n), turns: (0..n).map(turn).collect() }
    }

    /// `x(k)` gives the 2n coefficients
    fn run<'a>(&self, x: impl Fn(usize) -> f32, z: &'a mut [Complex; 128]) -> &'a [Complex] {
        let n = self.turns.len();
        let z = &mut z[..n];
        for (k, (z, turn)) in z.iter_mut().zip(&self.turns).enumerate() {
            *z = Complex { re: x(2 * n - 2 * k - 1), im: x(2 * k) }.times(*turn);
        }
        self.ifft.run(z);
        for (z, turn) in z.iter_mut().zip(&self.turns) {
            *z = z.times(*turn);
        }
        z
    }
}

impl Transform {
    pub fn new() -> Self {
        Self { long: Half::new(128), short: Half::new(64), window: window() }
    }

    /// Adds to `out` the 256 samples of a block. `overlap` is what the block before left, and what this one leaves
    pub fn run(&self, x: &[f32; 256], two: bool, overlap: &mut [f32; 256], out: &mut Vec<f32>) {
        let w = &self.window;
        let mut z = [Complex::default(); 128];
        let mut now = [0.0f32; 256];
        let mut next = [0.0f32; 256];
        if two {
            let y = self.short.run(|k| x[2 * k], &mut z);
            for n in 0..64 {
                now[2 * n] = -y[n].im;
                now[2 * n + 1] = y[63 - n].re;
                now[128 + 2 * n] = -y[n].re;
                now[128 + 2 * n + 1] = y[63 - n].im;
            }
            let y = self.short.run(|k| x[2 * k + 1], &mut z);
            for n in 0..64 {
                next[2 * n] = -y[n].re;
                next[2 * n + 1] = y[63 - n].im;
                next[128 + 2 * n] = y[n].im;
                next[128 + 2 * n + 1] = -y[63 - n].re;
            }
        } else {
            let y = self.long.run(|k| x[k], &mut z);
            for n in 0..64 {
                now[2 * n] = -y[64 + n].im;
                now[2 * n + 1] = y[63 - n].re;
                now[128 + 2 * n] = -y[n].re;
                now[128 + 2 * n + 1] = y[127 - n].im;
                next[2 * n] = -y[64 + n].re;
                next[2 * n + 1] = y[63 - n].im;
                next[128 + 2 * n] = y[n].im;
                next[128 + 2 * n + 1] = -y[127 - n].re;
            }
        }
        out.extend(now.iter().zip(w).zip(overlap.iter()).map(|((now, w), before)| 2.0 * (now * w + before)));
        for ((left, next), w) in overlap.iter_mut().zip(next).zip(w.iter().rev()) {
            *left = next * w;
        }
    }
}

/// The window of table 6.33 is a Kaiser-Bessel one with alpha = 5
fn window() -> [f32; 256] {
    let kaiser = |i: usize| {
        let x = i as f64 / 128.0 - 1.0;
        bessel_i0(5.0 * PI * (1.0 - x * x).sqrt())
    };
    let total: f64 = (0..=256).map(kaiser).sum();
    let mut sum = 0.0;
    std::array::from_fn(|i| {
        sum += kaiser(i);
        (sum / total).sqrt() as f32
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_is_the_one_of_the_table() {
        for (i, (got, table)) in window().iter().zip(super::super::tables::WINDOW).enumerate() {
            assert!((got - table).abs() < 0.000_006, "{i}: {got} and {table}");
        }
    }

    /// Blocks made with the formula of the forward transform (clause 7) come back as they were, long, short and mixed
    #[test]
    fn it_undoes_the_forward_transform() {
        let t = Transform::new();
        let w = window();
        let signal: Vec<f64> =
            (0..256 * 9).map(|i| (i as f64 * 0.05).sin() * 0.3 + (i as f64 * 1.7).sin() * 0.2).collect();
        let (mut overlap, mut out) = ([0.0; 256], Vec::new());
        for block in 0..8 {
            let two = [false, false, true, true, false, true, false, false][block];
            let x: Vec<f64> =
                (0..512).map(|n| signal[block * 256 + n] * w[if n < 256 { n } else { 511 - n }] as f64).collect();
            let forward = |x: &[f64], k: usize, alpha: f64| -> f64 {
                let n = x.len() as f64;
                x.iter()
                    .enumerate()
                    .map(|(i, x)| {
                        x * (2.0 * PI / (4.0 * n) * (2 * i + 1) as f64 * (2 * k + 1) as f64
                            + PI / 4.0 * (2 * k + 1) as f64 * (1.0 + alpha))
                            .cos()
                    })
                    .sum::<f64>()
                    * -2.0
                    / n
            };
            let coefficients: [f32; 256] = std::array::from_fn(|k| {
                (if !two {
                    forward(&x, k, 0.0)
                } else if k % 2 == 0 {
                    forward(&x[..256], k / 2, -1.0)
                } else {
                    forward(&x[256..], k / 2, 1.0)
                }) as f32
            });
            t.run(&coefficients, two, &mut overlap, &mut out);
        }
        // The first block has nothing before it
        for i in 256..256 * 8 {
            assert!((out[i] as f64 - signal[i]).abs() < 1e-5, "{i}: {} and {}", out[i], signal[i]);
        }
    }
}
