// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The inverse transform, with a complex FFT of a power of two

use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Complex {
    pub re: f32,
    pub im: f32,
}

impl Complex {
    fn turned(angle: f64) -> Self {
        Self { re: angle.cos() as f32, im: angle.sin() as f32 }
    }
    pub fn times(self, o: Self) -> Self {
        Self { re: self.re * o.re - self.im * o.im, im: self.re * o.im + self.im * o.re }
    }
    fn plus(self, o: Self) -> Self {
        Self { re: self.re + o.re, im: self.im + o.im }
    }
    fn minus(self, o: Self) -> Self {
        Self { re: self.re - o.re, im: self.im - o.im }
    }
}

/// Inverse FFT without scaling: `z[n] = Σ Z[k]·e^(+2πi·k·n/N)`
pub(crate) struct Ifft {
    /// The position of each input once its bits are reversed
    reversed: Vec<u16>,
    /// e^(2πi·k/N) for the first half of the circle
    turns: Vec<Complex>,
}

impl Ifft {
    pub fn new(n: usize) -> Self {
        assert!(n.is_power_of_two() && (4..=1 << 15).contains(&n));
        let bits = n.trailing_zeros();
        Self {
            reversed: (0..n as u32).map(|i| (i.reverse_bits() >> (32 - bits)) as u16).collect(),
            turns: (0..n / 2).map(|k| Complex::turned(2.0 * PI * k as f64 / n as f64)).collect(),
        }
    }

    pub fn run(&self, z: &mut [Complex]) {
        let n = self.reversed.len();
        assert_eq!(z.len(), n);
        for (i, r) in self.reversed.iter().enumerate() {
            if i < *r as usize {
                z.swap(i, *r as usize);
            }
        }
        // The first two rounds only turn by 0 and 90 degrees
        for q in z.chunks_exact_mut(4) {
            let (a, b, c, d) = (q[0].plus(q[1]), q[0].minus(q[1]), q[2].plus(q[3]), q[2].minus(q[3]));
            let d = Complex { re: -d.im, im: d.re };
            (q[0], q[1], q[2], q[3]) = (a.plus(c), b.plus(d), a.minus(c), b.minus(d));
        }
        let mut half = 4;
        while half < n {
            let step = n / (2 * half);
            for group in z.chunks_exact_mut(2 * half) {
                let (low, high) = group.split_at_mut(half);
                for ((a, b), t) in low.iter_mut().zip(high).zip(self.turns.iter().step_by(step)) {
                    let turned = b.times(*t);
                    (*a, *b) = (a.plus(turned), a.minus(turned));
                }
            }
            half *= 2;
        }
    }
}

/// The modified Bessel function I0, for a Kaiser window
pub(crate) fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    while term > sum * 1e-18 {
        term *= (x / (2.0 * k)) * (x / (2.0 * k));
        sum += term;
        k += 1.0;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fft_is_the_sum_it_says() {
        for n in [4usize, 8, 64, 128] {
            let input: Vec<Complex> = (0..n)
                .map(|i| Complex { re: ((i * 37 + 5) % 23) as f32 - 11.0, im: ((i * 17 + 3) % 19) as f32 - 9.0 })
                .collect();
            let mut z = input.clone();
            Ifft::new(n).run(&mut z);
            for (i, got) in z.iter().enumerate() {
                let (re, im) = input.iter().enumerate().fold((0.0f64, 0.0f64), |(re, im), (k, x)| {
                    let (s, c) = (2.0 * PI * (k * i % n) as f64 / n as f64).sin_cos();
                    (re + x.re as f64 * c - x.im as f64 * s, im + x.re as f64 * s + x.im as f64 * c)
                });
                assert!((got.re as f64 - re).abs() < 1e-3 && (got.im as f64 - im).abs() < 1e-3, "{n}: {i}");
            }
        }
    }
}
