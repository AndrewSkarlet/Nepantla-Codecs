// Ported to Rust from libspeex 1.2.1 (sb_celp.c and modes_wb.c).
// Copyright 2002-2008 Xiph.org Foundation, Jean-Marc Valin, David Rowe and others. All rights reserved.
// Under their 3-clause BSD licence, which is in LICENSES/Speex.txt

//! The bands above the first one: each one doubles the sample rate

use super::filters::*;
use super::narrow::Shapes;
use super::tables::*;
use crate::bits::BitReader;
use crate::{Error, Result};

const MARGIN: f32 = 0.05;

/// From the second mode on. The first one takes the excitation of the low band
const SHAPES: [Shapes; 2] = [
    Shapes { shapes: &HIGH_SHAPES_10_32, size: 10, bits: 5, signed: false },
    Shapes { shapes: &HIGH_SHAPES_8_128, size: 8, bits: 7, signed: true },
];

#[rustfmt::skip]
const GAINS: [f32; 16] = [
    0.97979, 1.28384, 1.68223, 2.20426, 2.88829, 3.78458, 4.95900, 6.49787, 8.51428, 11.15642, 14.61846, 19.15484,
    25.09895, 32.88761, 43.09325, 56.46588,
];

/// What a band needs of the ones below
pub(super) struct Below<'a> {
    pub silent: bool,
    pub at_the_top: [f32; 4],
    pub innovation: &'a [f32],
    pub loudness: [f32; 4],
}

pub(super) struct High {
    /// Samples that it adds: 160 from 4 to 8 kHz, and 320 from 8 to 16 kHz
    size: usize,
    lsp: Option<[f32; 8]>,
    lpc: [f32; 8],
    synthesis: [f32; 8],
    /// The excitation of the last subframe: this band is one late, as the first one
    late: Vec<f32>,
    random: Random,
    /// How loud the last frame was
    last: f32,
    join: Join,
    pub at_the_top: [f32; 4],
    pub innovation: Vec<f32>,
    pub loudness: [f32; 4],
}

impl High {
    pub fn new(size: usize) -> Self {
        Self {
            size,
            lsp: None,
            lpc: [0.0; 8],
            synthesis: [0.0; 8],
            late: vec![0.0; size / 4],
            random: Random(1000),
            last: 0.0,
            join: Join::new(),
            at_the_top: [0.0; 4],
            innovation: vec![0.0; 2 * size],
            loudness: [0.0; 4],
        }
    }

    /// `out` has the bands below in its first half
    pub fn decode(&mut self, b: &mut BitReader<'_>, below: Below<'_>, out: &mut [f32]) -> Result<()> {
        let mode = if b.left() >= 4 && b.peek16() >> 15 != 0 { b.read(4)? as usize & 7 } else { 0 };
        self.innovation.fill(0.0);
        let high = &mut out[self.size..];
        if mode == 0 {
            // Nothing was sent. If the voice is silent too, some noise goes on
            high.iter_mut().for_each(|x| *x = if below.silent { self.random.next(self.last) } else { 0.0 });
            synthesis(high, &self.lpc, &mut self.synthesis);
            self.lsp = None;
            self.join.run(out);
            return Ok(());
        }
        // The highest band has only one mode
        if mode > if self.size == 160 { 4 } else { 1 } {
            return Err(Error::Invalid("mode of a high band"));
        }

        let mut lsp: [f32; 8] = std::array::from_fn(|i| 0.3125 * i as f32 + 0.75);
        for (table, scale) in [(&HIGH_LSP_1, 0.0039062), (&HIGH_LSP_2, 0.0019531)] {
            let at = b.read(6)? as usize * 8;
            lsp.iter_mut().zip(&table[at..]).for_each(|(x, t)| *x = (*x as f64 + scale * *t as f64) as f32);
        }
        let from = self.lsp.unwrap_or(lsp);
        let length = self.size / 4;
        let mut energy = 0.0;
        for (sub, high) in high.chunks_exact_mut(length).enumerate() {
            let lpc = lsp_to_lpc(&interpolate(&from, &lsp, (sub + 1) as f32 / 4.0, MARGIN));
            // The filters of both bands have to agree where they meet
            let here = 1.0 + lpc.chunks_exact(2).map(|k| k[1] - k[0]).sum::<f32>();
            self.at_the_top[sub] = 1.0 + lpc.iter().sum::<f32>();
            let ratio = ((below.at_the_top[sub] as f64 + 0.01) / (here as f64 + 0.01)) as f32;

            let mut excitation = vec![0.0f32; length];
            if mode == 1 {
                let gain = (0.125 * (b.read(5)? as f64 - 10.0)).exp() as f32 / ratio;
                let folding = if self.size == 160 { 0.9 } else { 0.7 };
                let low = &below.innovation[sub * length..];
                for (i, (x, low)) in excitation.iter_mut().zip(low).enumerate() {
                    *x = folding * low * if i % 2 == 0 { gain } else { -gain };
                }
            } else {
                let gain = (0.87360 * GAINS[b.read(4)? as usize] as f64) as f32 * below.loudness[sub] / ratio;
                let shapes = &SHAPES[(mode > 2) as usize];
                shapes.read(b, &mut excitation)?;
                excitation.iter_mut().for_each(|x| *x *= gain);
                if mode == 4 {
                    let mut second = vec![0.0; length];
                    shapes.read(b, &mut second)?;
                    excitation.iter_mut().zip(second).for_each(|(x, s)| *x += s * (0.4 * gain as f64) as f32);
                }
            }
            let innovation = self.innovation[sub * 2 * length..].iter_mut().step_by(2);
            innovation.zip(&excitation).for_each(|(i, x)| *i = *x);

            high.copy_from_slice(&self.late);
            synthesis(high, &self.lpc, &mut self.synthesis);
            self.late = excitation;
            self.lpc = lpc;
            self.loudness[sub] = rms(&self.late);
            energy += self.loudness[sub] * self.loudness[sub] / 4.0;
        }
        self.last = energy.sqrt();
        self.lsp = Some(lsp);
        self.join.run(out);
        Ok(())
    }
}
