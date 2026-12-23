// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! How many bits each mantissa has: the model of hearing of 6.2, with whole numbers so that every decoder gets the
//! same

use super::tables::*;
use crate::{Error, Result};

/// A change to the masking curve: bands to skip, how many bands, and how much (4.4.3.51 to 4.4.3.53)
pub(super) type Delta = (u8, u8, u8);

/// The parameters that all the channels share
#[derive(Clone, Copy, Default)]
pub(super) struct Model {
    pub sample_rate_code: usize,
    pub slow_decay: i32,
    pub fast_decay: i32,
    pub slow_gain: i32,
    pub db_per_bit: i32,
    pub floor: i32,
}

impl Model {
    /// From the codes of the frame: slow and fast decay, slow gain, dB per bit and floor
    pub fn new(sample_rate_code: usize, codes: [u32; 5]) -> Self {
        Self {
            sample_rate_code,
            slow_decay: SLOW_DECAY[codes[0] as usize],
            fast_decay: FAST_DECAY[codes[1] as usize],
            slow_gain: SLOW_GAIN[codes[2] as usize],
            db_per_bit: DB_PER_BIT[codes[3] as usize],
            floor: FLOOR[codes[4] as usize],
        }
    }
}

/// What is different in each channel
pub(super) struct Request<'a> {
    pub exponents: &'a [u8; 256],
    /// First bin, and the one after the last
    pub start: usize,
    pub end: usize,
    pub fast_gain: usize,
    pub snr_offset: i32,
    /// Where the coupling channel starts from: fast and slow
    pub leaks: (i32, i32),
    pub deltas: &'a [Delta],
    /// `BIT_ALLOCATION` or `HYBRID_BIT_ALLOCATION`
    pub table: &'static [u8; 64],
}

/// The band of a bin (table 6.13)
fn band_of(bin: usize) -> usize {
    BAND_START.partition_point(|start| *start as usize <= bin) - 1
}

/// Fills in the pointers of the bins of the channel
#[allow(clippy::needless_range_loop)] // The bands go across several arrays
pub(super) fn allocate(m: &Model, r: &Request<'_>, pointers: &mut [u8; 256]) -> Result<()> {
    let (first, last) = (band_of(r.start), band_of(r.end - 1) + 1);
    let limits = |band: usize| (BAND_START[band] as usize).max(r.start)..(BAND_START[band + 1] as usize).min(r.end);
    let psd = |bin: usize| 3072 - ((r.exponents[bin] as i32) << 7);

    // 6.2.2.3: the power of each band, adding logarithms
    let mut power = [0i32; 50];
    for band in first..last {
        power[band] = limits(band).map(psd).reduce(log_add).unwrap_or(0);
    }

    // 6.2.2.4: how much each band masks the ones above it
    let mut excitation = [0i32; 50];
    let fast_gain = FAST_GAIN[r.fast_gain];
    let (mut fast, mut slow) = r.leaks;
    let mut begin = first;
    if first == 0 {
        let is_lfe = last == 7;
        let mut low = 0;
        for band in 0..2 {
            low = low_compensation(low, power[band], power[band + 1], band);
            excitation[band] = power[band] - fast_gain - low;
        }
        begin = 7;
        for band in 2..7 {
            let last_of_lfe = is_lfe && band == 6;
            if !last_of_lfe {
                low = low_compensation(low, power[band], power[band + 1], band);
            }
            fast = power[band] - fast_gain;
            slow = power[band] - m.slow_gain;
            excitation[band] = fast - low;
            if !last_of_lfe && power[band] <= power[band + 1] {
                begin = band + 1;
                break;
            }
        }
        for band in begin..last.min(22) {
            if !(is_lfe && band == 6) {
                low = low_compensation(low, power[band], power[band + 1], band);
            }
            fast = (fast - m.fast_decay).max(power[band] - fast_gain);
            slow = (slow - m.slow_decay).max(power[band] - m.slow_gain);
            excitation[band] = (fast - low).max(slow);
        }
        begin = 22;
    }
    for band in begin..last {
        fast = (fast - m.fast_decay).max(power[band] - fast_gain);
        slow = (slow - m.slow_decay).max(power[band] - m.slow_gain);
        excitation[band] = fast.max(slow);
    }

    // 6.2.2.5: the masking curve, never below the threshold of hearing
    let mut mask = [0i32; 50];
    for band in first..last {
        let quiet = (m.db_per_bit - power[band]).max(0) >> 2;
        mask[band] = (excitation[band] + quiet).max(HEARING_THRESHOLD[m.sample_rate_code][band] as i32);
    }

    // 6.2.2.6: the corrections of the encoder
    let mut band = 0;
    for &(skip, length, change) in r.deltas {
        band += skip as usize;
        let change = (change as i32 - if change >= 4 { 3 } else { 4 }) << 7;
        for _ in 0..length {
            *mask.get_mut(band).ok_or(Error::Invalid("bit allocation delta"))? += change;
            band += 1;
        }
    }

    // 6.2.2.7: what is above the curve needs bits
    for band in first..last {
        let level = ((mask[band] - r.snr_offset - m.floor).max(0) & 0x1fe0) + m.floor;
        for bin in limits(band) {
            pointers[bin] = r.table[((psd(bin) - level) >> 5).clamp(0, 63) as usize];
        }
    }
    Ok(())
}

fn log_add(a: i32, b: i32) -> i32 {
    a.max(b) + LOG_ADD[((a - b).unsigned_abs() as usize >> 1).min(255)] as i32
}

fn low_compensation(low: i32, this: i32, next: i32, band: usize) -> i32 {
    match band {
        0..=19 if this + 256 == next => {
            if band < 7 {
                384
            } else {
                320
            }
        }
        0..=19 if this > next => (low - 64).max(0),
        0..=19 => low,
        _ => (low - 128).max(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_are_the_ones_of_table_6_13() {
        let bands = [
            (0, 0),
            (27, 27),
            (28, 28),
            (30, 28),
            (31, 29),
            (48, 34),
            (49, 35),
            (85, 41),
            (96, 41),
            (97, 42),
            (133, 45),
            (228, 48),
            (229, 49),
            (252, 49),
        ];
        for (bin, band) in bands {
            assert_eq!(band_of(bin), band, "bin {bin}");
        }
    }

    #[test]
    fn a_louder_bin_never_gets_fewer_bits() {
        let model = Model::new(0, [2, 1, 1, 2, 7]);
        for table in [&BIT_ALLOCATION, &HYBRID_BIT_ALLOCATION] {
            let mut before = [0u8; 256];
            for offset in 0..=63 {
                let mut pointers = [0u8; 256];
                let r = Request {
                    exponents: &[10; 256],
                    start: 0,
                    end: 253,
                    fast_gain: 4,
                    snr_offset: (offset - 15) << 6,
                    leaks: (0, 0),
                    deltas: &[],
                    table,
                };
                allocate(&model, &r, &mut pointers).unwrap();
                assert!(pointers.iter().zip(&before).all(|(now, before)| now >= before));
                before = pointers;
            }
            assert!(before[..253].iter().all(|p| *p == *table.last().unwrap()));
        }
    }
}
