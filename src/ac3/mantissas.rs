// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! From the bits of the mantissas to their values (6.3 and E.2.4.4)

use super::tables::{HYBRID_BITS, MANTISSA_BITS, REMAP, VECTORS};
use crate::bits::BitReader;
use crate::{Error, Result};

/// The mantissas of one block. The ones with 3, 5 and 11 levels go in groups that are shared among channels, so
/// there can be some left from the last one
#[derive(Default)]
pub(super) struct Mantissas {
    three: Group<2>,
    five: Group<2>,
    eleven: Group<1>,
}

struct Group<const N: usize> {
    values: [f32; N],
    left: usize,
}

impl<const N: usize> Default for Group<N> {
    fn default() -> Self {
        Self { values: [0.0; N], left: 0 }
    }
}

impl<const N: usize> Group<N> {
    /// The next value: one of the ones that are left, or the first of a new group of `bits` bits
    fn next(&mut self, b: &mut BitReader<'_>, levels: u32, bits: u32) -> Result<f32> {
        if self.left > 0 {
            self.left -= 1;
            return Ok(self.values[N - 1 - self.left]);
        }
        let mut code = b.read(bits)?;
        // The last value is the one of the units
        for value in self.values.iter_mut().rev() {
            *value = symmetric(code % levels, levels);
            code /= levels;
        }
        if code >= levels {
            return Err(Error::Invalid("mantissa group"));
        }
        self.left = N;
        Ok(symmetric(code, levels))
    }
}

/// Tables 6.19 to 6.23
fn symmetric(code: u32, levels: u32) -> f32 {
    (2 * code as i32 - (levels as i32 - 1)) as f32 / levels as f32
}

impl Mantissas {
    /// The next mantissa, with the pointer of its bin. `None` if it has no bits
    pub fn next(&mut self, b: &mut BitReader<'_>, pointer: u8) -> Result<Option<f32>> {
        let bits = MANTISSA_BITS[pointer as usize] as u32;
        Ok(Some(match pointer {
            0 => return Ok(None),
            1 => self.three.next(b, 3, 5)?,
            2 => self.five.next(b, 5, 7)?,
            4 => self.eleven.next(b, 11, 7)?,
            3 | 5 => {
                let (code, levels) = (b.read(bits)?, (1 << bits) - 1);
                if code >= levels {
                    return Err(Error::Invalid("mantissa"));
                }
                symmetric(code, levels)
            }
            _ => b.signed(bits)? as f32 / (1u32 << (bits - 1)) as f32,
        }))
    }
}

/// The mantissas of the six blocks of a channel with the adaptive hybrid transform, still without the exponents.
/// `out` has a row for each bin of `pointers`; the ones with no bits stay as they are
pub(super) fn hybrid(b: &mut BitReader<'_>, pointers: &[u8], out: &mut [[f32; 6]]) -> Result<()> {
    // 8 is the first pointer with gains; which one is the last depends on the mode (table E.2.3)
    let mode = b.read(2)?;
    let with_gain = |p: u8| mode > 0 && (8..if mode == 1 { 12 } else { 17 }).contains(&p);
    let mut gains = Vec::with_capacity(pointers.len() + 2);
    let count = pointers.iter().filter(|p| with_gain(**p)).count();
    while gains.len() < count {
        match mode {
            3 => {
                let code = b.read(5)?;
                if code >= 27 {
                    return Err(Error::Invalid("gain group"));
                }
                gains.extend([code / 9, code % 9 / 3, code % 3]);
            }
            _ => gains.push(b.read(1)? * mode),
        }
    }
    let mut gains = gains.into_iter();
    for (&pointer, values) in pointers.iter().zip(out) {
        match pointer {
            0 => {}
            1..=7 => {
                let index = b.read(HYBRID_BITS[pointer as usize] as u32)?;
                *values = VECTORS[pointer as usize - 1][index as usize].map(|v| v as f32 / 32768.0);
            }
            _ => {
                // 0, 1 and 2 are gains of 1, 2 and 4
                let gain = if with_gain(pointer) { gains.next().unwrap_or(0) } else { 0 };
                for value in values.iter_mut() {
                    *value = gain_adaptive(b, pointer, gain)?;
                }
            }
        }
        if pointer > 0 {
            *values = inverse_dct(*values);
        }
    }
    Ok(())
}

/// One mantissa of table E.2.5
fn gain_adaptive(b: &mut BitReader<'_>, pointer: u8, gain: u32) -> Result<f32> {
    let bits = HYBRID_BITS[pointer as usize] as u32;
    let fraction = |code: i32, bits: u32| code as f32 / (1u32 << (bits - 1)) as f32;
    let (code, bits) = if gain == 0 {
        (b.signed(bits)?, bits)
    } else {
        let short = bits - gain;
        let code = b.signed(short)?;
        // The most negative value is the mark of a long one
        if code != -(1 << (short - 1)) {
            return Ok(fraction(code, short) / (1 << gain) as f32);
        }
        let long = if gain == 1 { bits - 1 } else { bits };
        (b.signed(long)?, long)
    };
    let x = fraction(code, bits);
    let [a, positive, negative] = REMAP[pointer as usize - 8][gain as usize].map(|v| v as f32 / 32768.0);
    Ok(x + a * x + if code >= 0 { positive } else { negative })
}

/// E.2.4.5
fn inverse_dct(x: [f32; 6]) -> [f32; 6] {
    // cos(j·π/12), for j from 0 to 6: the rest of the circle is the same with the sign changed
    const COS: [f32; 7] = [1.0, 0.965_925_8, 0.866_025_4, 0.707_106_77, 0.5, 0.258_819_04, 0.0];
    let cos = |j: usize| {
        let j = j % 24;
        let j = if j > 12 { 24 - j } else { j };
        if j > 6 {
            -COS[12 - j]
        } else {
            COS[j]
        }
    };
    std::array::from_fn(|m| x[0] + std::f32::consts::SQRT_2 * (1..6).map(|j| x[j] * cos(j * (2 * m + 1))).sum::<f32>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_are_shared_and_in_order() {
        // 5 bits: 2·9 + 0·3 + 1; 3 bits: 6; then the group goes on
        let data = [0b1001_1110, 0b0000_0000];
        let mut b = BitReader::new(&data);
        let mut m = Mantissas::default();
        let mut next = |p| m.next(&mut b, p).unwrap();
        assert_eq!(
            [next(1), next(3), next(0), next(1), next(1)],
            [Some(2.0 / 3.0), Some(6.0 / 7.0), None, Some(-2.0 / 3.0), Some(0.0)]
        );
        assert_eq!(Mantissas::default().next(&mut BitReader::new(&[0xff]), 1), Err(Error::Invalid("mantissa group")));
    }

    #[test]
    fn the_dct_is_the_sum_of_the_standard() {
        let x = [0.5f32, -0.25, 0.125, 0.75, -0.5, 0.3];
        for (m, got) in inverse_dct(x).into_iter().enumerate() {
            let sum: f64 = x
                .iter()
                .enumerate()
                .map(|(j, x)| {
                    let r = if j == 0 { std::f64::consts::FRAC_1_SQRT_2 } else { 1.0 };
                    std::f64::consts::SQRT_2
                        * r
                        * *x as f64
                        * ((j * (2 * m + 1)) as f64 * std::f64::consts::PI / 12.0).cos()
                })
                .sum();
            assert!((got as f64 - sum).abs() < 1e-6);
        }
    }

    /// The step of each quantizer is the one of table E.2.5
    #[test]
    fn gains_have_the_steps_of_the_table() {
        for pointer in 8..=16u8 {
            let m = HYBRID_BITS[pointer as usize] as u32;
            let value = |code: u32, bits: u32, gain| {
                let data = ((code as u64) << (64 - bits)).to_be_bytes();
                gain_adaptive(&mut BitReader::new(&data), pointer, gain).unwrap()
            };
            let near = |a: f32, b: f64| assert!((a as f64 - b).abs() < 1.0 / 16384.0, "{pointer}: {a} and {b}");
            near(value(1, m, 0), 2.0 / ((1u32 << m) - 1) as f64);
            near(value(1, m - 1, 1), 1.0 / (1u32 << (m - 1)) as f64);
            near(value(1, m - 2, 2), 1.0 / (1u32 << (m - 1)) as f64);
            let long = |k: u32, gain: u32| {
                let short: u32 = m - gain;
                let long = if gain == 1 { m - 1 } else { m };
                value(1u32 << (short - 1) << long | k, short + long, gain)
            };
            near(long(1, 1) - long(0, 1), 1.0 / ((1u32 << (m - 1)) - 1) as f64);
            near(long(1, 2) - long(0, 2), 3.0 / ((1u32 << (m + 1)) - 2) as f64);
            // The long ones start where the short ones end
            near(long(0, 1), 0.5);
            near(long(0, 2), 0.25);
        }
    }
}
