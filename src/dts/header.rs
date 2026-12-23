// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The start of a frame (5.3, 5.4 and 7.4) and the four ways to write it to a file

use std::borrow::Cow;

use crate::bits::BitReader;
use crate::{Channels, Error, Result};

pub(super) const CORE_SYNC: u32 = 0x7ffe_8001;
pub(super) const EXTENSION_SYNC: u32 = 0x6458_2025;

/// Bytes that are always enough to read a header
const LONGEST_HEADER: usize = 16;

/// How the 16-bit words of a stream are written
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Packing {
    /// As in the standard: 16 bits, the high byte first
    Words,
    /// 16 bits, the low byte first
    SwappedWords,
    /// 14 bits in each 16, the high byte first
    Words14,
    /// 14 bits in each 16, the low byte first: DTS in a CD or a WAV
    SwappedWords14,
}

impl Packing {
    /// How the frame at the start of `data` is written, if there is one
    pub fn detect(data: &[u8]) -> Option<Self> {
        match *data.get(..6)? {
            [0x7f, 0xfe, 0x80, 0x01, ..] | [0x64, 0x58, 0x20, 0x25, ..] => Some(Packing::Words),
            [0xfe, 0x7f, 0x01, 0x80, ..] => Some(Packing::SwappedWords),
            [0x1f, 0xff, 0xe8, 0x00, 0x07, x] if x >> 4 == 0xf => Some(Packing::Words14),
            [0xff, 0x1f, 0x00, 0xe8, x, 0x07] if x >> 4 == 0xf => Some(Packing::SwappedWords14),
            _ => None,
        }
    }

    /// The same stream as in the standard, which is how [`Decoder`](super::Decoder) and [`Frames`](super::Frames)
    /// want it. Without a copy if it already is
    pub fn unpack(self, data: &[u8]) -> Cow<'_, [u8]> {
        let words = data.chunks_exact(2);
        match self {
            Packing::Words => Cow::Borrowed(data),
            Packing::SwappedWords => words.flat_map(|w| [w[1], w[0]]).collect(),
            Packing::Words14 | Packing::SwappedWords14 => {
                let (mut out, mut waiting, mut bits) = (Vec::with_capacity(data.len() / 8 * 7 + 2), 0u32, 0);
                for w in words {
                    let word = if self == Packing::Words14 { [w[0], w[1]] } else { [w[1], w[0]] };
                    waiting = waiting << 14 | (u16::from_be_bytes(word) & 0x3fff) as u32;
                    bits += 14;
                    while bits >= 8 {
                        bits -= 8;
                        out.push((waiting >> bits) as u8);
                    }
                }
                Cow::Owned(out)
            }
        }
    }
}

/// The header of a frame of the core (table 5-1)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    /// Bytes of the frame, header included, without the extension that can go after it (DTS-HD)
    pub frame_size: usize,
    /// Sample rate, in Hz
    pub sample_rate: u32,
    /// Samples of each channel in the frame
    pub frames: usize,
    /// The channels of the core
    pub channels: Channels,
    /// The two channels are two different programmes, not the left and the right
    pub dual_mono: bool,
    /// Bits of the samples before they were encoded: 16, 20 or 24
    pub source_bits: u8,
    /// How many dB to lower it, from 0 to 31, so that the dialogue is as loud as in others. The decoder does not
    /// apply it
    pub dialogue_attenuation: u8,
    pub(super) crc: bool,
    /// The positions of the coded channels, without the LFE
    pub(super) positions: &'static [Channels],
    pub(super) lossless_steps: bool,
    pub(super) dynamic_range: bool,
    pub(super) check_each: bool,
    /// Samples of the LFE for each 256 of the others, and 0 without LFE
    pub(super) lfe: u8,
    pub(super) keeps_history: bool,
    pub(super) perfect: bool,
    pub(super) front_difference: bool,
    pub(super) surround_difference: bool,
}

/// The first channels of each arrangement (table 5-4). The ones with more than five go in an extension
fn arrangement(amode: u32) -> Option<&'static [Channels]> {
    use Channels as C;
    Some(match amode {
        0 => &[C::FRONT_CENTER],
        1..=4 => &[C::FRONT_LEFT, C::FRONT_RIGHT],
        5 => &[C::FRONT_CENTER, C::FRONT_LEFT, C::FRONT_RIGHT],
        6 => &[C::FRONT_LEFT, C::FRONT_RIGHT, C::BACK_CENTER],
        7 => &[C::FRONT_CENTER, C::FRONT_LEFT, C::FRONT_RIGHT, C::BACK_CENTER],
        8 => &[C::FRONT_LEFT, C::FRONT_RIGHT, C::SIDE_LEFT, C::SIDE_RIGHT],
        9 => &[C::FRONT_CENTER, C::FRONT_LEFT, C::FRONT_RIGHT, C::SIDE_LEFT, C::SIDE_RIGHT],
        _ => return None,
    })
}

impl FrameHeader {
    /// Reads the header at the start of `data`, which does not need to have the whole frame: 16 bytes are enough
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut b = BitReader::new(&data[..data.len().min(LONGEST_HEADER)]);
        if b.read(32)? != CORE_SYNC {
            return Err(Error::Invalid("no sync word"));
        }
        let normal = b.flag()?;
        let short = b.read(5)?;
        let crc = b.flag()?;
        let blocks = b.read(7)? as usize + 1;
        let frame_size = b.read(14)? as usize + 1;
        let amode = b.read(6)?;
        let sample_rate = match b.read(4)? {
            1 => 8_000,
            2 => 16_000,
            3 => 32_000,
            6 => 11_025,
            7 => 22_050,
            8 => 44_100,
            11 => 12_000,
            12 => 24_000,
            13 => 48_000,
            _ => return Err(Error::Invalid("sample rate")),
        };
        let rate = b.read(5)?;
        b.skip(1)?;
        let dynamic_range = b.flag()?;
        b.skip(1 + 1 + 1 + 3 + 1)?; // TIMEF, AUXF, HDCD, EXT_AUDIO_ID, EXT_AUDIO
        let check_each = b.flag()?;
        let lfe = b.read(2)? as u8;
        let keeps_history = b.flag()?;
        if crc {
            b.skip(16)?;
        }
        let perfect = b.flag()?;
        let version = b.read(4)?;
        b.skip(2)?; // CHIST
        let source_bits = match b.read(3)? {
            0 | 1 => 16,
            2 | 3 => 20,
            5 | 6 => 24,
            _ => return Err(Error::Invalid("source resolution")),
        };
        let front_difference = b.flag()?;
        let surround_difference = b.flag()?;
        let level = b.read(4)? as u8;

        if blocks < 6 || frame_size < 96 || normal && (short != 31 || blocks % 8 != 0) {
            return Err(Error::Invalid("frame size"));
        }
        if lfe == 3 {
            return Err(Error::Invalid("LFE"));
        }
        if version > 7 {
            return Err(Error::Unsupported("a later version of DTS"));
        }
        let positions = arrangement(amode).ok_or(Error::Unsupported("more than five channels in the core"))?;
        let all = positions.iter().fold(Channels::NONE, |all, p| all | *p);
        Ok(Self {
            frame_size,
            sample_rate,
            frames: blocks * 32,
            channels: if lfe > 0 { all | Channels::LFE } else { all },
            dual_mono: amode == 1,
            source_bits,
            dialogue_attenuation: match version {
                6 => 16 + level,
                7 => level,
                _ => 0,
            },
            crc,
            positions,
            lossless_steps: rate == 31,
            dynamic_range,
            check_each,
            lfe,
            keeps_history,
            perfect,
            front_difference: front_difference || amode == 3,
            surround_difference: surround_difference && positions.contains(&Channels::SIDE_LEFT),
        })
    }

    /// The positions of all the channels, in the order they are coded
    pub(super) fn coded(&self) -> impl Iterator<Item = Channels> + Clone {
        self.positions.iter().copied().chain((self.lfe > 0).then_some(Channels::LFE))
    }

    /// Bits of the header
    pub(super) fn bits(&self) -> usize {
        104 + if self.crc { 16 } else { 0 }
    }
}
