// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What the start of a frame says: `syncinfo` and the first fields of `bsi` (4.3.1, 4.3.2 and E.1.2.2)

use super::tables::{BIT_RATES, SAMPLE_RATES};
use crate::bits::BitReader;
use crate::{Channels, Error, Result};

/// Every frame starts with it
pub(super) const SYNC_WORD: u16 = 0x0b77;

/// Bytes that are always enough to read a header
const LONGEST_HEADER: usize = 16;

/// Which of the two formats a frame is
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// AC-3 (Dolby Digital)
    Ac3,
    /// E-AC-3 (Dolby Digital Plus)
    Eac3,
}

/// What a frame is part of. In AC-3, always `Independent`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamType {
    /// It can be decoded on its own
    Independent,
    /// More channels for the independent frame that goes before it
    Dependent,
    /// It can be decoded on its own, and it was AC-3 before
    Converted,
}

/// The header of a frame
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    /// AC-3 or E-AC-3
    pub format: Format,
    /// Bytes of the whole frame, header included
    pub frame_size: usize,
    /// Sample rate, in Hz
    pub sample_rate: u32,
    /// Samples of each channel in the frame: 1536, or 256, 512 or 768 in some E-AC-3
    pub frames: usize,
    /// The channels of this frame. A dependent frame can have ones that the independent one does not
    pub channels: Channels,
    /// The two channels are two different programmes, not the left and the right
    pub dual_mono: bool,
    /// How many dB below full scale the dialogue is, from 1 to 31. The decoder does not apply it
    pub dialogue_level: u8,
    /// What the frame is part of
    pub stream_type: StreamType,
    /// Which one it is among the ones of its type. 0 in AC-3
    pub substream: u8,
    /// `acmod`: which full bandwidth channels are coded (table 4.3)
    pub(super) acmod: u8,
    pub(super) lfe: bool,
    pub(super) sample_rate_code: usize,
    /// The position of each coded channel, the LFE last. Two of them can share one (dual mono never does)
    pub(super) positions: Vec<Channels>,
}

impl FrameHeader {
    /// Reads the header at the start of `data`, which does not need to have the whole frame: 16 bytes are enough
    pub fn parse(data: &[u8]) -> Result<Self> {
        let short = data.len() < LONGEST_HEADER;
        Self::read(&data[..data.len().min(LONGEST_HEADER)]).map_err(|e| match e {
            // Cut in the middle of the header, whatever it looks like so far
            Error::Truncated if !short => Error::Invalid("header"),
            e => e,
        })
    }

    fn read(data: &[u8]) -> Result<Self> {
        let mut b = BitReader::new(data);
        if b.read(16)? != SYNC_WORD as u32 {
            return Err(Error::Invalid("no sync word"));
        }
        // It is in the same place in both formats (E.1.1)
        let mut ahead = b.clone();
        ahead.skip(24)?;
        match ahead.read(5)? {
            bsid @ 0..=8 => Self::read_ac3(b, bsid),
            11..=16 => Self::read_eac3(b),
            _ => Err(Error::Unsupported("a version of AC-3 that is not in the standard")),
        }
    }

    fn read_ac3(mut b: BitReader<'_>, bsid: u32) -> Result<Self> {
        b.skip(16)?; // crc1
        let sample_rate_code = b.read(2)? as usize;
        let sample_rate = *SAMPLE_RATES.get(sample_rate_code).ok_or(Error::Invalid("sample rate"))?;
        let size_code = b.read(6)? as usize;
        let kbps = *BIT_RATES.get(size_code / 2).ok_or(Error::Invalid("frame size"))? as usize;
        // Table 4.13: 1536 samples at that bit rate, in words of 16 bits. At 44.1 kHz it is not a whole number, and
        // the last bit of the code says when there is one more
        let words =
            kbps * 1000 * 1536 / 16 / sample_rate as usize + if sample_rate == 44_100 { size_code & 1 } else { 0 };
        b.skip(5 + 3)?; // bsid, bsmod
        let acmod = b.read(3)? as u8;
        if acmod & 1 != 0 && acmod != 1 {
            b.skip(2)?; // cmixlev
        }
        if acmod & 4 != 0 {
            b.skip(2)?; // surmixlev
        }
        if acmod == 2 {
            b.skip(2)?; // dsurmod
        }
        let lfe = b.flag()?;
        let dialogue_level = b.read(5)? as u8;
        // Versions 9 and 10 halve the sample rate, but they are not in the standard
        debug_assert!(bsid <= 8);
        let positions = positions(acmod, lfe);
        Ok(Self {
            format: Format::Ac3,
            frame_size: words * 2,
            sample_rate,
            frames: 1536,
            channels: union(&positions),
            dual_mono: acmod == 0,
            dialogue_level: if dialogue_level == 0 { 31 } else { dialogue_level },
            stream_type: StreamType::Independent,
            substream: 0,
            acmod,
            lfe,
            sample_rate_code,
            positions,
        })
    }

    fn read_eac3(mut b: BitReader<'_>) -> Result<Self> {
        let stream_type = match b.read(2)? {
            0 => StreamType::Independent,
            1 => StreamType::Dependent,
            2 => StreamType::Converted,
            _ => return Err(Error::Invalid("stream type")),
        };
        let substream = b.read(3)? as u8;
        let words = b.read(11)? as usize + 1;
        let sample_rate_code = b.read(2)? as usize;
        let sample_rate = *SAMPLE_RATES.get(sample_rate_code).ok_or(Error::Unsupported("reserved sample rate"))?;
        let blocks = [1, 2, 3, 6][b.read(2)? as usize];
        let acmod = b.read(3)? as u8;
        let lfe = b.flag()?;
        b.skip(5)?; // bsid
        let dialogue_level = b.read(5)? as u8;
        if b.flag()? {
            b.skip(8)?; // compr
        }
        if acmod == 0 {
            b.skip(5)?; // dialnorm2
            if b.flag()? {
                b.skip(8)?; // compr2
            }
        }
        let mut positions = positions(acmod, lfe);
        if stream_type == StreamType::Dependent && b.flag()? {
            let map = custom_positions(b.read(16)?);
            if map.len() != positions.len() {
                return Err(Error::Invalid("channel map"));
            }
            positions = map;
        }
        Ok(Self {
            format: Format::Eac3,
            frame_size: words * 2,
            sample_rate,
            frames: blocks * 256,
            channels: union(&positions),
            dual_mono: acmod == 0 && stream_type != StreamType::Dependent,
            dialogue_level: if dialogue_level == 0 { 31 } else { dialogue_level },
            stream_type,
            substream,
            acmod,
            lfe,
            sample_rate_code,
            positions,
        })
    }

    /// The frame starts something to decode on its own: the main programme, not one more channel of it or another
    /// programme
    pub(super) fn starts_unit(&self) -> bool {
        self.stream_type != StreamType::Dependent && self.substream == 0
    }
}

fn union(positions: &[Channels]) -> Channels {
    positions.iter().fold(Channels::NONE, |all, p| all | *p)
}

/// Table 4.3, and the LFE at the end
fn positions(acmod: u8, lfe: bool) -> Vec<Channels> {
    use Channels as C;
    let full: &[C] = match acmod {
        0 | 2 => &[C::FRONT_LEFT, C::FRONT_RIGHT],
        1 => &[C::FRONT_CENTER],
        3 => &[C::FRONT_LEFT, C::FRONT_CENTER, C::FRONT_RIGHT],
        4 => &[C::FRONT_LEFT, C::FRONT_RIGHT, C::BACK_CENTER],
        5 => &[C::FRONT_LEFT, C::FRONT_CENTER, C::FRONT_RIGHT, C::BACK_CENTER],
        6 => &[C::FRONT_LEFT, C::FRONT_RIGHT, C::SIDE_LEFT, C::SIDE_RIGHT],
        _ => &[C::FRONT_LEFT, C::FRONT_CENTER, C::FRONT_RIGHT, C::SIDE_LEFT, C::SIDE_RIGHT],
    };
    full.iter().copied().chain(lfe.then_some(C::LFE)).collect()
}

/// Table E.1.4: each bit of `chanmap`, from the highest, is a position or two
fn custom_positions(map: u32) -> Vec<Channels> {
    use Channels as C;
    const LOCATIONS: [&[Channels]; 16] = [
        &[C::FRONT_LEFT],
        &[C::FRONT_CENTER],
        &[C::FRONT_RIGHT],
        &[C::SIDE_LEFT],
        &[C::SIDE_RIGHT],
        &[C::FRONT_LEFT_OF_CENTER, C::FRONT_RIGHT_OF_CENTER],
        &[C::BACK_LEFT, C::BACK_RIGHT],
        &[C::BACK_CENTER],
        &[C::TOP_CENTER],
        &[C::SURROUND_DIRECT_LEFT, C::SURROUND_DIRECT_RIGHT],
        &[C::WIDE_LEFT, C::WIDE_RIGHT],
        &[C::TOP_FRONT_LEFT, C::TOP_FRONT_RIGHT],
        &[C::TOP_FRONT_CENTER],
        &[C::TOP_SIDE_LEFT, C::TOP_SIDE_RIGHT],
        &[C::LFE2],
        &[C::LFE],
    ];
    (0..16).filter(|bit| map >> (15 - bit) & 1 != 0).flat_map(|bit| LOCATIONS[bit].iter().copied()).collect()
}
