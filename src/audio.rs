// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::f32::consts::FRAC_1_SQRT_2;
use std::fmt;
use std::ops::{BitOr, BitOrAssign};

/// Which channels there are, as a set of positions.
///
/// The bits are the ones of `dwChannelMask` in a WAV file; the ones above bit 17 do not exist there. The samples of
/// an [`AudioBuffer`] are always in the order of the bits, from the lowest to the highest.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Channels(u32);

macro_rules! positions {
    ($($(#[$doc:meta])* $name:ident = $bit:literal, $short:literal;)*) => {
        impl Channels {
            $($(#[$doc])* pub const $name: Channels = Channels(1 << $bit);)*
            const NAMES: &'static [(u32, &'static str)] = &[$(($bit, $short)),*];
        }
    };
}

positions! {
    /// Front left
    FRONT_LEFT = 0, "FL";
    /// Front right
    FRONT_RIGHT = 1, "FR";
    /// Front centre
    FRONT_CENTER = 2, "FC";
    /// Low frequency effects
    LFE = 3, "LFE";
    /// Back left (the rear pair of 7.1)
    BACK_LEFT = 4, "BL";
    /// Back right (the rear pair of 7.1)
    BACK_RIGHT = 5, "BR";
    /// Between the left and the centre
    FRONT_LEFT_OF_CENTER = 6, "FLC";
    /// Between the right and the centre
    FRONT_RIGHT_OF_CENTER = 7, "FRC";
    /// Back centre (the single surround channel)
    BACK_CENTER = 8, "BC";
    /// Side left (the left surround of 5.1)
    SIDE_LEFT = 9, "SL";
    /// Side right (the right surround of 5.1)
    SIDE_RIGHT = 10, "SR";
    /// Above the listener
    TOP_CENTER = 11, "TC";
    /// Front left, above
    TOP_FRONT_LEFT = 12, "TFL";
    /// Front centre, above
    TOP_FRONT_CENTER = 13, "TFC";
    /// Front right, above
    TOP_FRONT_RIGHT = 14, "TFR";
    /// Back left, above
    TOP_BACK_LEFT = 15, "TBL";
    /// Back centre, above
    TOP_BACK_CENTER = 16, "TBC";
    /// Back right, above
    TOP_BACK_RIGHT = 17, "TBR";
    /// Second low frequency effects channel
    LFE2 = 18, "LFE2";
    /// Side left, above
    TOP_SIDE_LEFT = 19, "TSL";
    /// Side right, above
    TOP_SIDE_RIGHT = 20, "TSR";
    /// Between the front left and the side
    WIDE_LEFT = 24, "WL";
    /// Between the front right and the side
    WIDE_RIGHT = 25, "WR";
    /// Left surround, heard straight from its speaker
    SURROUND_DIRECT_LEFT = 26, "SDL";
    /// Right surround, heard straight from its speaker
    SURROUND_DIRECT_RIGHT = 27, "SDR";
}

impl Channels {
    /// No channels
    pub const NONE: Channels = Channels(0);
    /// Left and right
    pub const STEREO: Channels = Channels(0b11);
    /// All the ones of a side
    const LEFT: Channels = Channels(1 | 1 << 4 | 1 << 6 | 1 << 9 | 1 << 12 | 1 << 15 | 1 << 19 | 1 << 24 | 1 << 26);
    const RIGHT: Channels =
        Channels(1 << 1 | 1 << 5 | 1 << 7 | 1 << 10 | 1 << 14 | 1 << 17 | 1 << 20 | 1 << 25 | 1 << 27);

    /// The set as bits
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// How many there are
    pub const fn count(self) -> usize {
        self.0.count_ones() as usize
    }

    /// Whether all of `other` are here
    pub const fn contains(self, other: Channels) -> bool {
        self.0 & other.0 == other.0
    }

    /// Each position on its own, in the order of the samples
    pub fn iter(self) -> impl Iterator<Item = Channels> {
        (0..32).map(|bit| Channels(1 << bit)).filter(move |c| self.contains(*c))
    }

    /// Where in each frame the samples of a position are. `None` if it is not here
    #[allow(dead_code)] // Not every format needs it
    pub(crate) fn index_of(self, position: Channels) -> Option<usize> {
        self.contains(position).then(|| (self.0 & (position.0 - 1)).count_ones() as usize)
    }
}

impl BitOr for Channels {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        Channels(self.0 | other.0)
    }
}

impl BitOrAssign for Channels {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

impl fmt::Debug for Channels {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<_> = Self::NAMES.iter().filter(|(bit, _)| self.0 >> bit & 1 != 0).map(|(_, n)| *n).collect();
        write!(f, "Channels({})", names.join(" "))
    }
}

/// Decoded audio: interleaved samples, and what they are
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioBuffer {
    pub(crate) sample_rate: u32,
    pub(crate) channels: Channels,
    pub(crate) samples: Vec<f32>,
    pub(crate) lossless_bits: Option<u8>,
}

impl AudioBuffer {
    /// Sample rate, in Hz
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// The channels, in the order of the samples
    pub fn channels(&self) -> Channels {
        self.channels
    }

    /// The samples, interleaved. Full scale is ±1.0, but a lossy codec can go over it: they are not clipped
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// If the samples are exactly the ones that were encoded, how many bits they had. Multiplied by 2^(bits - 1),
    /// each one is a whole number
    pub fn lossless_bits(&self) -> Option<u8> {
        self.lossless_bits
    }

    /// Samples of each channel
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels.count().max(1)
    }

    /// The same audio with other channels: each one in its place, and silence in the ones that it does not have. What has no
    /// place there is heard from the front, 3 dB lower, as in a mix to stereo; the low frequency effects are not
    #[allow(dead_code)] // Not every format needs it
    pub(crate) fn rearrange(&mut self, channels: Channels, spare: &mut Vec<f32>) {
        use Channels as C;
        if self.channels == channels {
            return;
        }
        let centre = channels.index_of(C::FRONT_CENTER);
        let left = channels.index_of(C::FRONT_LEFT).or(centre);
        let right = channels.index_of(C::FRONT_RIGHT).or(centre);
        // Where each one goes, how much of it, and whether it is also in a second place
        let places: Vec<(Option<usize>, Option<usize>, f32)> = (self.channels.iter())
            .map(|c| match channels.index_of(c) {
                Some(place) => (Some(place), None, 1.0),
                None if (C::LFE | C::LFE2).contains(c) => (None, None, 0.0),
                None if C::LEFT.contains(c) => (left, None, FRAC_1_SQRT_2),
                None if C::RIGHT.contains(c) => (right, None, FRAC_1_SQRT_2),
                None => (left, right, FRAC_1_SQRT_2),
            })
            .collect();
        spare.clear();
        spare.resize(self.frames() * channels.count(), 0.0);
        let new = spare.chunks_exact_mut(channels.count().max(1));
        for (from, to) in self.samples.chunks_exact(self.channels.count().max(1)).zip(new) {
            for (x, (one, other, gain)) in from.iter().zip(&places) {
                for place in one.iter().chain(other) {
                    to[*place] += x * gain;
                }
            }
        }
        std::mem::swap(&mut self.samples, spare);
        self.channels = channels;
    }

    pub(crate) fn clear(&mut self) {
        *self = AudioBuffer { samples: std::mem::take(&mut self.samples), ..Default::default() };
        self.samples.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_go_in_the_order_of_the_bits() {
        let c = Channels::SIDE_RIGHT | Channels::STEREO | Channels::LFE | Channels::SIDE_LEFT;
        assert_eq!(format!("{c:?}"), "Channels(FL FR LFE SL SR)");
        assert_eq!((c.count(), c.bits()), (5, 0x60b));
        assert_eq!(c.index_of(Channels::SIDE_LEFT), Some(3));
        assert_eq!(c.index_of(Channels::FRONT_CENTER), None);
        assert_eq!(c.iter().last(), Some(Channels::SIDE_RIGHT));
    }

    #[test]
    fn every_channel_goes_to_its_place_or_to_its_side() {
        use Channels as C;
        // The names say the side
        let side = |s| C::NAMES.iter().filter(|(_, n)| n[1..].contains(s)).fold(0, |all, (bit, _)| all | 1 << bit);
        assert_eq!((C::LEFT.0, C::RIGHT.0), (side('L'), side('R')));

        let five = C::STEREO | C::FRONT_CENTER | C::LFE | C::SIDE_LEFT | C::SIDE_RIGHT;
        let with = |channels: Channels, samples: &[f32], new: Channels| {
            let mut b = AudioBuffer { channels, samples: samples.to_vec(), ..Default::default() };
            b.rearrange(new, &mut Vec::new());
            assert_eq!((b.channels(), b.frames()), (new, samples.len() / channels.count()));
            b.samples.iter().map(|x| (x * 100.0).round() as i32).collect::<Vec<_>>()
        };
        assert_eq!(with(C::STEREO, &[0.1, 0.2, 0.3, 0.4], five), [10, 20, 0, 0, 0, 0, 30, 40, 0, 0, 0, 0]);
        assert_eq!(with(five, &[0.1, 0.2, 0.4, 1.0, 0.2, 0.3], C::STEREO), [10 + 28 + 14, 20 + 28 + 21]);
        assert_eq!(with(C::FRONT_CENTER, &[0.5], C::STEREO), [35, 35]);
        assert_eq!(with(C::STEREO, &[0.2, 0.4], C::FRONT_CENTER), [42]);
    }
}
