// Ported to Rust from the AMR-NB decoder of OpenCORE (opencore-amr 0.1.6): the basic operations.
// Copyright (C) 1998-2009 PacketVideo; portions (C) 3GPP Organizational Partners. It has changes: it is written again in
// another language. Under the Apache License 2.0, which is in LICENSES/OpenCORE.txt

//! The arithmetic of the 3GPP: whole numbers of 16 and 32 bits that stop at their limits instead of going round

/// `a * b`, where 32768 is 1
pub(super) fn mult(a: i16, b: i16) -> i16 {
    ((a as i32 * b as i32) >> 15).min(32767) as i16
}

/// `2 * a * b`
pub(super) fn l_mult(a: i16, b: i16) -> i32 {
    (a as i32 * b as i32).saturating_mul(2)
}

pub(super) fn l_mac(sum: i32, a: i16, b: i16) -> i32 {
    sum.saturating_add(l_mult(a, b))
}

pub(super) fn l_msu(sum: i32, a: i16, b: i16) -> i32 {
    sum.saturating_sub(l_mult(a, b))
}

/// Left if `n` is positive, and right if it is negative
pub(super) fn shl(x: i16, n: i16) -> i16 {
    if n < 0 {
        x >> (-n).min(15)
    } else {
        ((x as i64) << n.min(16)).clamp(-32768, 32767) as i16
    }
}

pub(super) fn shr(x: i16, n: i16) -> i16 {
    shl(x, -n)
}

pub(super) fn l_shl(x: i32, n: i16) -> i32 {
    if n < 0 {
        x >> (-n).min(31)
    } else {
        ((x as i64) << n.min(32)).clamp(i32::MIN as i64, i32::MAX as i64) as i32
    }
}

pub(super) fn l_shr(x: i32, n: i16) -> i32 {
    l_shl(x, -n)
}

/// To the right, to the nearest one
pub(super) fn l_shr_round(x: i32, n: i16) -> i32 {
    match n {
        32.. => 0,
        1.. => (x >> n.min(31)) + (x >> (n - 1) & 1),
        _ => l_shr(x, n),
    }
}

/// The 16 highest bits, to the nearest one
pub(super) fn round(x: i32) -> i16 {
    (x.saturating_add(0x8000) >> 16) as i16
}

/// How much `x` can go to the left
pub(super) fn norm(x: i32) -> i16 {
    if x == 0 {
        0
    } else {
        (x ^ (x >> 31)).leading_zeros() as i16 - 1
    }
}

pub(super) fn norm16(x: i16) -> i16 {
    if x == 0 {
        0
    } else {
        (x ^ (x >> 15)).leading_zeros() as i16 - 1
    }
}

/// `a / b`, where 32768 is 1. Both are positive, and `a` is not larger
pub(super) fn div(a: i16, b: i16) -> i16 {
    if a > b || a < 0 || b == 0 {
        0
    } else {
        (((a as i32) << 15) / b as i32).min(32767) as i16
    }
}

/// The base 2 logarithm, as an exponent and a fraction
pub(super) fn logarithm(x: i32) -> (i16, i16) {
    if x <= 0 {
        return (0, 0);
    }
    let shift = norm(x);
    let x = x << shift >> 10;
    let (i, rest) = ((x >> 15) as usize - 32, x & 0x7fff);
    let step = (LOGARITHM[i] - LOGARITHM[i + 1]) as i32;
    (30 - shift, ((((LOGARITHM[i] as i32) << 16) - ((step * rest) << 1)) >> 16) as i16)
}

/// The opposite
pub(super) fn power(exponent: i16, fraction: i16) -> i32 {
    let x = l_mult(fraction, 32);
    let (i, rest) = ((x >> 16 & 31) as usize, (x >> 1 & 0x7fff) as i16);
    let x = l_msu((POWER[i] as i32) << 16, POWER[i] - POWER[i + 1], rest);
    l_shr_round(x, 30i16.wrapping_sub(exponent))
}

/// One divided by the square root of `x`, which is as much to the left as it can be, times 2 to the `exponent`
pub(super) fn inverse_root_normal(x: i32, exponent: i16) -> (i32, i16) {
    if x <= 0 {
        return (i32::MAX, 0);
    }
    let x = x >> (9 + (exponent & 1));
    let (i, rest) = (((x >> 16) as usize).clamp(16, 63) - 16, (x >> 1 & 0x7fff) as i16);
    let root = l_msu((INVERSE_ROOT[i] as i32) << 16, INVERSE_ROOT[i] - INVERSE_ROOT[i + 1], rest);
    (root, -((exponent - 1) >> 1))
}

/// One divided by the square root
fn inverse_root(x: i32) -> i32 {
    let shift = norm(x);
    let (root, exponent) = inverse_root_normal(l_shl(x, shift), 31 - shift);
    l_shl(root, exponent)
}

/// How much louder something with the energy `like` is than something with the energy `x`, where 2^23 is the same.
/// `None` if `x` is silence
pub(super) fn how_much_louder(like: i32, x: i32) -> Option<i32> {
    if x == 0 {
        return None;
    }
    if like == 0 {
        return Some(0);
    }
    let (a, b) = (norm(x) - 1, norm(like));
    let ratio = div(round(l_shl(x, a)), round(l_shl(like, b)));
    Some(inverse_root(l_shr((ratio as i32) << 7, a - b)))
}

/// The one in the middle of an odd number of them
pub(super) fn median<const N: usize>(x: &[i16; N]) -> i16 {
    let mut x = *x;
    x.sort_unstable();
    x[N / 2]
}

/// Takes out the first one, and puts another one at the end
pub(super) fn push<const N: usize>(x: &mut [i16; N], last: i16) {
    x.copy_within(1.., 0);
    x[N - 1] = last;
}

/// One divided by the square root, the base 2 logarithm and the power of 2
#[rustfmt::skip]
const INVERSE_ROOT: [i16; 49] = [
    32767, 31790, 30894, 30070, 29309, 28602, 27945, 27330, 26755, 26214, 25705, 25225, 24770, 24339, 23930, 23541,
    23170, 22817, 22479, 22155, 21845, 21548, 21263, 20988, 20724, 20470, 20225, 19988, 19760, 19539, 19326, 19119,
    18919, 18725, 18536, 18354, 18176, 18004, 17837, 17674, 17515, 17361, 17211, 17064, 16921, 16782, 16646, 16514,
    16384,
];

#[rustfmt::skip]
const LOGARITHM: [i16; 33] = [
    0, 1455, 2866, 4236, 5568, 6863, 8124, 9352, 10549, 11716, 12855, 13967, 15054, 16117, 17156, 18172, 19167,
    20142, 21097, 22033, 22951, 23852, 24735, 25603, 26455, 27291, 28113, 28922, 29716, 30497, 31266, 32023, 32767,
];

#[rustfmt::skip]
const POWER: [i16; 33] = [
    16384, 16743, 17109, 17484, 17867, 18258, 18658, 19066, 19484, 19911, 20347, 20792, 21247, 21713, 22188, 22674,
    23170, 23678, 24196, 24726, 25268, 25821, 26386, 26964, 27554, 28158, 28774, 29405, 30048, 30706, 31379, 32066,
    32767,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_stops_at_the_limits() {
        assert_eq!((mult(-32768, -32768), mult(16384, 3), mult(-1, 1)), (32767, 1, -1));
        assert_eq!(
            (l_mult(-32768, -32768), l_mac(i32::MAX, 1, 1), l_msu(i32::MIN, 1, 1)),
            (i32::MAX, i32::MAX, i32::MIN)
        );
        assert_eq!(
            (shl(100, 9), shl(-100, 40), shl(0, 40), shl(-5, -1), shr(-5, 40), shr(3, -2)),
            (32767, -32768, 0, -3, -1, 12)
        );
        assert_eq!((l_shl(1 << 20, 12), l_shl(-1, 32), l_shr(-8, 2), l_shr(5, -1)), (i32::MAX, i32::MIN, -2, 10));
        assert_eq!((l_shr_round(5, 1), l_shr_round(4, 1), l_shr_round(9, 40), l_shr_round(3, -1)), (3, 2, 0, 6));
        assert_eq!((round(0x18000), round(0x17fff), round(i32::MAX)), (2, 1, 32767));
        assert_eq!((norm(1), norm(-1), norm(0), norm(0x4000_0000), norm16(1), norm16(-32768)), (30, 31, 0, 0, 14, 0));
        assert_eq!((div(1, 3), div(5, 5), div(6, 5), div(0, 0)), (10922, 32767, 0, 0));
        assert_eq!(median(&[5, 1, 4, 2, 3]), 3);
    }
}
