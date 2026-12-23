// Ported to Rust from the AMR-WB decoder of OpenCORE (opencore-amr 0.1.6): the shape of the voice.
// Copyright (C) 1998-2009 PacketVideo; portions (C) 3GPP Organizational Partners. It has changes: it is written again in
// another language. Under the Apache License 2.0, which is in LICENSES/OpenCORE.txt

//! The shape of the voice: immittance spectral frequencies (ISF), pairs (ISP) and the filters that come from them

use super::super::ops::*;
use super::tables::*;
use super::ORDER;

pub(super) type Isf = [i16; ORDER];

/// The filter of what is over 6.4 kHz at the lowest rate has more coefficients
pub(super) const HIGH_ORDER: usize = 20;

pub(super) const FLAT_ISF: Isf =
    [1024, 2048, 3072, 4096, 5120, 6144, 7168, 8192, 9216, 10240, 11264, 12288, 13312, 14336, 15360, 3840];

/// In order, and with some room between each two
pub(super) fn separate(mut isf: Isf) -> Isf {
    let mut lowest = 128;
    for x in &mut isf[..ORDER - 1] {
        *x = (*x).max(lowest);
        lowest = x.saturating_add(128);
    }
    isf
}

/// Between two of them. `part`: 32767 is the second one
pub(super) fn between(a: &Isf, b: &Isf, part: i16) -> Isf {
    std::array::from_fn(|i| round(l_mac(l_mult(a[i], 32767 - part), b[i], part)))
}

pub(super) struct Frequencies {
    pub last: Isf,
    error: Isf,
    history: [Isf; 3],
}

impl Frequencies {
    pub fn new() -> Self {
        Self { last: FLAT_ISF, error: [0; ORDER], history: [FLAT_ISF; 3] }
    }

    pub fn forget_error(&mut self) {
        self.error = [0; ORDER];
    }

    /// The ones of a frame. Whoever calls it has to put them in `last`
    pub fn read(&mut self, lowest: bool, mut p: impl FnMut(u32) -> usize) -> Isf {
        let mut isf = [0i16; ORDER];
        let mut add = |from: usize, book: &[i16], count: usize, index: usize| {
            for (x, y) in isf[from..from + count].iter_mut().zip(&book[index * count..]) {
                *x = x.saturating_add(*y);
            }
        };
        add(0, &ISF_BOOK_1, 9, p(8));
        add(9, &ISF_BOOK_2, 7, p(8));
        if lowest {
            add(0, &ISF_BOOK_LOW_21, 5, p(7));
            add(5, &ISF_BOOK_LOW_22, 4, p(7));
            add(9, &ISF_BOOK_LOW_23, 7, p(6));
        } else {
            add(0, &ISF_BOOK_21, 3, p(6));
            add(3, &ISF_BOOK_22, 3, p(7));
            add(6, &ISF_BOOK_23, 3, p(7));
            add(9, &ISF_BOOK_24, 3, p(5));
            add(12, &ISF_BOOK_25, 4, p(5));
        }
        let error = std::mem::replace(&mut self.error, isf);
        let isf: Isf =
            std::array::from_fn(|i| isf[i].saturating_add(ISF_MEAN[i]).saturating_add(mult(10923, error[i])));
        self.history = [isf, self.history[0], self.history[1]];
        separate(isf)
    }

    /// The ones of a damaged frame
    pub fn guess(&mut self) -> Isf {
        let mean: Isf = std::array::from_fn(|i| {
            round(self.history.iter().fold(l_mult(ISF_MEAN[i], 8192), |sum, isf| l_mac(sum, isf[i], 8192)))
        });
        let isf: Isf = std::array::from_fn(|i| mult(29491, self.last[i]).saturating_add(mult(3277, mean[i])));
        self.error =
            std::array::from_fn(|i| isf[i].saturating_sub(mean[i].saturating_add(mult(self.error[i], 10923))) >> 1);
        separate(isf)
    }
}

/// The ones of the noise
pub(super) fn read_noise(mut p: impl FnMut(u32) -> usize) -> Isf {
    let mut isf = NOISE_MEAN;
    let books: [(&[i16], usize, u32); 5] = [
        (&NOISE_BOOK_1, 2, 6),
        (&NOISE_BOOK_2, 3, 6),
        (&NOISE_BOOK_3, 3, 6),
        (&NOISE_BOOK_4, 4, 5),
        (&NOISE_BOOK_5, 4, 5),
    ];
    let mut from = 0;
    for (book, count, bits) in books {
        for (x, y) in isf[from..from + count].iter_mut().zip(&book[p(bits) * count..]) {
            *x = x.saturating_add(*y);
        }
        from += count;
    }
    separate(isf)
}

/// From frequencies to pairs
pub(super) fn isf_to_isp<const N: usize>(mut isf: [i16; N]) -> [i16; N] {
    isf[N - 1] = shl(isf[N - 1], 1);
    isf.map(|x| {
        let x = x.clamp(0, 1 << 14) as i32;
        let i = (x >> 7).min(127);
        let (a, b) = (ISF_COSINE[i as usize] as i32, ISF_COSINE[i as usize + 1] as i32);
        (a + (((b - a) * (x - (i << 7))) >> 7)) as i16
    })
}

/// `a * b`, where 65536 is 1
pub(super) fn by_16(a: i32, b: i16) -> i32 {
    ((a as i64 * b as i64) >> 16) as i32
}

/// From pairs to a filter of `N - 1` coefficients. It is scaled if it does not fit, only for the noise
pub(super) fn isp_to_filter<const N: usize>(isp: &[i16], scale: bool) -> [i16; N] {
    let order = N - 1;
    let half = order / 2;
    // The long one has more room in the middle of the calculation
    let room = if half > 8 { 2 } else { 0 };
    let polynomial = |from: usize, count: usize| {
        let mut f = [0i32; HIGH_ORDER / 2 + 1];
        f[0] = 1 << (23 - room);
        f[1] = -(isp[from] as i32) << (9 - room);
        for i in 2..=count {
            let x = isp[from + 2 * (i - 1)];
            f[i] = f[i - 2];
            for k in (2..=i).rev() {
                let product = l_shl(by_16(f[k - 1], x), 2);
                f[k] = f[k].wrapping_sub(product).wrapping_add(f[k - 2]);
            }
            f[1] = f[1].wrapping_sub((x as i32) << (9 - room));
        }
        f.map(|x| l_shl(x, room))
    };
    let (mut a, mut b) = (polynomial(0, half), polynomial(1, half - 1));
    for i in (2..half).rev() {
        b[i] = b[i].wrapping_sub(b[i - 2]);
    }
    let last = isp[order - 1];
    for i in 0..half {
        a[i] = a[i].wrapping_add(by_16(a[i], last) << 1);
        b[i] = b[i].wrapping_sub(by_16(b[i], last) << 1);
    }
    let middle = a[half].saturating_add(by_16(a[half], last) << 1);
    let whole = |i: usize| match i {
        0 => 1 << 24,
        i if i == half => middle,
        i if i < half => a[i].saturating_add(b[i]),
        i => a[order - i].saturating_sub(b[order - i]),
    };
    let mut less = 0;
    if scale {
        let most = (1..order).filter(|i| *i != half).fold(1, |most, i| most | whole(i) ^ whole(i) >> 31);
        less = (4 - norm(most)).max(0);
    }
    std::array::from_fn(|i| {
        if i == order {
            l_shr_round(last as i32, 3 + less) as i16
        } else {
            l_shr_round(whole(i), 12 + less) as i16
        }
    })
}

pub(super) type Filter = [i16; ORDER + 1];

/// Each coefficient gets smaller
pub(super) fn weigh<const N: usize>(filter: &[i16; N], by: i16) -> [i16; N] {
    let times = |a: i16, b: i16| ((a as i32 * b as i32 + 0x4000) >> 15) as i16;
    let mut factor = by;
    std::array::from_fn(|i| {
        if i == 0 {
            return filter[0];
        }
        let x = times(filter[i], factor);
        factor = times(factor, by);
        x
    })
}

/// The pairs for what is over 6.4 kHz, which goes on like what is below
pub(super) fn extrapolate(isf: &Isf) -> [i16; HIGH_ORDER] {
    let mut high = [0i16; HIGH_ORDER];
    high[..ORDER].copy_from_slice(isf);
    high[HIGH_ORDER - 1] = isf[ORDER - 1];
    let mut steps: [i16; ORDER - 2] = std::array::from_fn(|i| isf[i + 1].saturating_sub(isf[i]));
    let mean = round(steps[2..].iter().fold(0, |sum, x| l_mac(sum, *x, 2731)));
    let shift = match steps.iter().copied().max() {
        Some(x @ 1..) => norm16(x),
        _ => 11,
    };
    steps = steps.map(|x| shl(x, shift));
    let mean = shl(mean, shift);
    // How far away the steps are the most similar ones
    let similar = [2, 3, 4].map(|far| {
        (7..ORDER - 2).fold(0i32, |sum, i| {
            let x = l_mult(steps[i].saturating_sub(mean), steps[i - far].saturating_sub(mean));
            let (high, low) = ((x >> 16) as i16, (x >> 1 & 0x7fff) as i16);
            sum.saturating_add(l_mac(l_mult(high, high), mult(high, low), 2))
        })
    });
    let mut best = if similar[0] > similar[1] { 0 } else { 1 };
    if similar[2] > similar[best] {
        best = 2;
    }
    for i in ORDER - 1..HIGH_ORDER - 1 {
        let step = high[i - 2 - best].saturating_sub(high[i - 3 - best]);
        high[i] = high[i - 1].saturating_add(step);
    }
    // So that they end at the right place
    let end = mult(high[2].saturating_sub(high[4].saturating_add(high[3])), 5461).wrapping_add(20390).min(19456);
    let right = end.saturating_sub(high[ORDER - 2]);
    let now = high[HIGH_ORDER - 2].saturating_sub(high[ORDER - 2]);
    let (mut by, mut shift) = (0, 0);
    if right > 0 && now > 0 {
        let (a, b) = (norm16(right) - 1, norm16(now));
        by = div(shl(right, a), shl(now, b));
        shift = b - a;
    }
    let mut steps: [i16; 4] = std::array::from_fn(|i| {
        let i = i + ORDER - 1;
        shl(mult(high[i].saturating_sub(high[i - 1]), by), shift)
    });
    for i in 1..4 {
        if (steps[i] as i32 + steps[i - 1] as i32) < 1280 {
            if steps[i] > steps[i - 1] {
                steps[i - 1] = 1280i16.saturating_sub(steps[i]);
            } else {
                steps[i] = 1280i16.saturating_sub(steps[i - 1]);
            }
        }
    }
    for (i, step) in steps.iter().enumerate() {
        high[ORDER - 1 + i] = high[ORDER - 2 + i].saturating_add(*step);
    }
    for x in &mut high[..HIGH_ORDER - 1] {
        *x = mult(*x, 26214);
    }
    isf_to_isp(high)
}
