// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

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
}
