// Ported to Rust from the AMR-NB decoder of OpenCORE (opencore-amr 0.1.6): the line spectral frequencies and the filters.
// Copyright (C) 1998-2009 PacketVideo; portions (C) 3GPP Organizational Partners. It has changes: it is written again in
// another language. Under the Apache License 2.0, which is in LICENSES/OpenCORE.txt

//! The shape of the spectrum: line spectral frequencies (LSF) and pairs (LSP), and the filters that come from them

use super::super::ops::*;
use super::tables::*;
use super::{Mode, ORDER};

type Lsf = [i16; ORDER];
pub(super) type Filter = [i16; ORDER + 1];

/// The LSP of silence, before the first frame
pub(super) const FLAT: Lsf = [30000, 26000, 21000, 15000, 8000, 0, -8000, -15000, -21000, -26000];

/// The least distance between two frequencies
pub(super) const GAP: i16 = 205;

pub(super) struct Frequencies {
    /// What the last ones were different from the prediction
    pub error: Lsf,
    pub last: Lsf,
}

impl Frequencies {
    pub fn new() -> Self {
        Self { error: [0; ORDER], last: LSF_MEAN_5 }
    }

    /// Reads the ones of a frame. The highest rate has two for each frame, and the others have only the second one.
    /// Gives them as LSP
    pub fn read(&mut self, mode: Mode, p: &mut impl FnMut() -> i16) -> (Lsf, Lsf) {
        let mut entry = |book: &'static [i16], size: usize, step: usize| {
            let at = p() as usize * step * size;
            &book[at.min(book.len() - size)..][..size]
        };
        if mode != Mode::Mr122 {
            let (first, step, last): (&[i16], _, &[i16]) = match mode {
                Mode::Mr475 | Mode::Mr515 => (&LSF_BOOK_3_1, 2, &LSF_BOOK_515_3),
                Mode::Mr795 => (&LSF_BOOK_795_1, 1, &LSF_BOOK_3_3),
                _ => (&LSF_BOOK_3_1, 1, &LSF_BOOK_3_3),
            };
            let parts = [entry(first, 3, 1), entry(&LSF_BOOK_3_2, 3, step), entry(last, 4, 1)].concat();
            let error: Lsf = std::array::from_fn(|i| parts[i]);
            let predicted: Lsf = std::array::from_fn(|i| mult(self.error[i], LSF_PREDICTION_3[i]));
            let lsp = self.keep(&error, &predicted, &LSF_MEAN_3);
            return (lsp, lsp);
        }
        let mut parts = [[0i16; ORDER]; 2];
        let books: [&[i16]; 5] = [&LSF_BOOK_5_1, &LSF_BOOK_5_2, &LSF_BOOK_5_3, &LSF_BOOK_5_4, &LSF_BOOK_5_5];
        for (i, book) in books.iter().enumerate() {
            let mut index = p() as usize;
            let mut sign = 1;
            if i == 2 {
                sign -= 2 * (index & 1) as i16;
                index >>= 1;
            }
            // Two for each half of the frame
            for (j, x) in book[index * 4..][..4].iter().enumerate() {
                parts[j / 2][2 * i + j % 2] = sign * x;
            }
        }
        let predicted = self.error.map(|x| mult(x, 21299));
        let middle = lsf_to_lsp(&separate(sum(&parts[0], &sum(&LSF_MEAN_5, &predicted))));
        (middle, self.keep(&parts[1], &predicted, &LSF_MEAN_5))
    }

    /// The ones of a frame of noise. The first parameter is from where they start
    pub fn read_noise(&mut self, p: &[i16]) -> Lsf {
        self.error.copy_from_slice(&NOISE_LSF_ERROR[p[0] as usize * ORDER..][..ORDER]);
        let entry = |book: &'static [i16], size: usize, index: i16| &book[index as usize * size..][..size];
        let parts =
            [entry(&LSF_BOOK_3_1, 3, p[1]), entry(&LSF_BOOK_3_2, 3, p[2]), entry(&LSF_BOOK_3_3, 4, p[3])].concat();
        let error = std::array::from_fn(|i| parts[i]);
        let predicted = self.error;
        let lsp = self.keep(&error, &predicted, &LSF_MEAN_3);
        self.error = [0; ORDER];
        lsp
    }

    /// For a damaged frame: they go back to the mean little by little
    pub fn guess(&mut self, mode: Mode) -> (Lsf, Lsf) {
        let high = mode == Mode::Mr122;
        let (mean, stays, comes) = if high { (&LSF_MEAN_5, 31128, 1639) } else { (&LSF_MEAN_3, 29491, 3277) };
        let new: Lsf = std::array::from_fn(|i| mult(mean[i], comes).saturating_add(mult(self.last[i], stays)));
        for i in 0..ORDER {
            let predicted = mult(self.error[i], if high { 21299 } else { LSF_PREDICTION_3[i] });
            self.error[i] = new[i].saturating_sub(mean[i].saturating_add(predicted));
        }
        self.last = separate(new);
        let lsp = lsf_to_lsp(&self.last);
        (lsp, lsp)
    }

    fn keep(&mut self, error: &Lsf, predicted: &Lsf, mean: &Lsf) -> Lsf {
        self.last = separate(sum(error, &sum(mean, predicted)));
        self.error = *error;
        lsf_to_lsp(&self.last)
    }
}

fn sum(a: &Lsf, b: &Lsf) -> Lsf {
    std::array::from_fn(|i| a[i].saturating_add(b[i]))
}

/// Moves the ones that are too near
pub(super) fn separate(mut lsf: Lsf) -> Lsf {
    let mut least = GAP;
    for x in &mut lsf {
        *x = (*x).max(least);
        least = x.wrapping_add(GAP);
    }
    lsf
}

pub(super) fn lsf_to_lsp(lsf: &Lsf) -> Lsf {
    lsf.map(|x| {
        if x >= 0x4000 {
            return LSF_COSINE[64];
        }
        let (i, rest) = ((x >> 8) as usize, (x & 0xff) as i32);
        LSF_COSINE[i] + (((LSF_COSINE[i + 1] as i32 - LSF_COSINE[i] as i32) * rest) >> 8) as i16
    })
}

pub(super) fn lsp_to_lsf(lsp: &Lsf) -> Lsf {
    let mut lsf = [0; ORDER];
    let mut i = 63;
    for (lsf, x) in lsf.iter_mut().zip(lsp).rev() {
        while i > 0 && LSF_COSINE[i] < *x {
            i -= 1;
        }
        let step = (*x as i32 - LSF_COSINE[i] as i32) * LSF_SLOPE[i] as i32;
        *lsf = ((step + 0x800) >> 12) as i16 + ((i as i16) << 8);
    }
    lsf
}

/// The LSF of a subframe, for deciding whether they change
pub(super) fn lsf_between(from: &Lsf, to: &Lsf, subframe: usize) -> Lsf {
    std::array::from_fn(|i| {
        let (a, b) = (from[i], to[i]);
        match subframe {
            0 => (a - (a >> 2)).saturating_add(b >> 2),
            1 => (a >> 1) + (b >> 1),
            2 => (a >> 2).saturating_add(b - (b >> 2)),
            _ => b,
        }
    })
}

/// The filters of the four subframes, from the LSP of the last frame and the ones of this one
pub(super) fn filters(mode: Mode, last: &Lsf, middle: &Lsf, new: &Lsf) -> [Filter; 4] {
    let half = |a: &Lsf, b: &Lsf| std::array::from_fn(|i| (a[i] >> 1) + (b[i] >> 1));
    let quarter = |a: &Lsf, b: &Lsf| std::array::from_fn(|i| a[i] - (a[i] >> 2) + (b[i] >> 2));
    let lsp = if mode == Mode::Mr122 {
        [half(last, middle), *middle, half(middle, new), *new]
    } else {
        [quarter(last, new), half(new, last), quarter(new, last), *new]
    };
    lsp.map(|lsp| lsp_to_filter(&lsp))
}

pub(super) fn lsp_to_filter(lsp: &Lsf) -> Filter {
    // Each half of the pairs makes a polynomial
    let half = |from: usize| {
        let mut f = [0i32; 6];
        f[0] = 1 << 24;
        f[1] = -(lsp[from] as i32) << 10;
        for i in 2..6 {
            let x = lsp[from + 2 * (i - 1)] as i32;
            f[i] = f[i - 2];
            for j in (2..=i).rev() {
                let (high, low) = (f[j - 1] >> 16, f[j - 1] >> 1 & 0x7fff);
                let product = high.wrapping_mul(x).wrapping_add((low * x) >> 15);
                f[j] = f[j].wrapping_add(f[j - 2]).wrapping_sub(product.wrapping_mul(4));
            }
            f[1] = f[1].wrapping_sub(x << 10);
        }
        f
    };
    let (a, b) = (half(0), half(1));
    let mut filter = [4096; ORDER + 1];
    for i in 1..6 {
        let (a, b) = (a[i].wrapping_add(a[i - 1]), b[i].wrapping_sub(b[i - 1]));
        filter[i] = (a.wrapping_add(b).wrapping_add(1 << 12) >> 13) as i16;
        filter[11 - i] = (a.wrapping_sub(b).wrapping_add(1 << 12) >> 13) as i16;
    }
    filter
}

/// From the excitation to the voice. `memory` has the last samples that came out
pub(super) fn synthesis<const N: usize>(filter: &Filter, x: &[i16; N], memory: &Lsf) -> [i16; N] {
    let mut out = [0i16; N];
    for n in 0..N {
        let mut sum = 0x800i32.wrapping_add(x[n] as i32 * filter[0] as i32);
        for (i, k) in filter.iter().enumerate().skip(1) {
            let past = if n >= i { out[n - i] } else { memory[ORDER + n - i] };
            sum = sum.wrapping_sub(*k as i32 * past as i32);
        }
        out[n] = (sum >> 12).clamp(-32768, 32767) as i16;
    }
    out
}

/// The opposite. `x` starts with the samples before
pub(super) fn residual(filter: &Filter, x: &[i16], out: &mut [i16]) {
    for (n, out) in out.iter_mut().enumerate() {
        let past = x[n..=n + ORDER].iter().rev().zip(filter);
        *out = (past.fold(0x800i32, |sum, (x, k)| sum.wrapping_add(*x as i32 * *k as i32)) >> 12) as i16;
    }
}
