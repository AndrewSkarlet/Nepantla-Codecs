// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The extension substream of DTS-HD: what is in it and where (7.5)

use super::header::EXTENSION_SYNC;
use crate::bits::BitReader;
use crate::{Error, Result};

/// The bits of `nuCoreExtensionMask` (table 7-15) for what makes the core better, in either substream
pub(super) const OTHERS: u32 = 0x002 | 0x004 | 0x008 | 0x020 | 0x040 | 0x080;
const EXTENSION_CORE: u32 = 0x010;
const XBR: u32 = 0x020;
const XXCH: u32 = 0x040;
const X96: u32 = 0x080;
const LBR: u32 = 0x100;
const XLL: u32 = 0x200;

/// What the lossless decoder needs of the first asset
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Lossless<'a> {
    pub data: &'a [u8],
    /// Where in `data` a frame starts, and how many frames later it has to sound
    pub sync: Option<(usize, usize)>,
    /// The channels are for speakers
    pub speakers: bool,
    /// Which coding components there are (table 7-15)
    pub components: u32,
    /// Another number is another stream
    pub stream: u32,
}

/// Which one of the substreams of the frame is at the start of `data`, and how many bytes it says it has
pub(super) fn index_and_size(data: &[u8]) -> Option<(u32, usize)> {
    let mut b = BitReader::new(data);
    b.skip(32 + 8).ok()?;
    let index = b.read(2).ok()?;
    let (header, size) = if b.flag().ok()? { (12, 20) } else { (8, 16) };
    b.skip(header).ok()?;
    Some((index, b.read(size).ok()? as usize + 1))
}

/// Table 7-2 and 7-5 to 7-7. Gives how many bytes the substream has, and its lossless part if it has one
pub(super) fn parse(data: &[u8]) -> Result<(usize, Option<Lossless<'_>>)> {
    let mut b = BitReader::new(data);
    if b.read(32)? != EXTENSION_SYNC {
        return Err(Error::Invalid("no sync word"));
    }
    b.skip(8)?;
    let index = b.read(2)?;
    let (header_bits, size_bits) = if b.flag()? { (12, 20) } else { (8, 16) };
    let header_size = b.read(header_bits)? as usize + 1;
    let size = b.read(size_bits)? as usize + 1;
    let header = data.get(..header_size).ok_or(Error::Truncated)?;
    let data = data.get(..size).ok_or(Error::Truncated)?;
    // Without the sync word and the byte that anyone can change
    if header_size < 7 || header_size > size || super::crc16(&header[5..]) != 0 {
        return Err(Error::Checksum);
    }
    // The others are for mixing with this one, like the comments of a director
    if index != 0 {
        return Ok((size, None));
    }

    let mut b = BitReader::new(&header[..header_size - 2]);
    b.skip(32 + 8 + 2 + 1 + header_bits as usize + size_bits as usize)?;
    let fixed = b.flag()?;
    let (mut assets, mut mixes) = (1, false);
    let mut mix_channels = Vec::new();
    if fixed {
        b.skip(2 + 3)?;
        if b.flag()? {
            b.skip(36)?;
        }
        let presentations = b.read(3)? as usize + 1;
        assets = b.read(3)? as usize + 1;
        // With index 0 there is one mask of one bit for each presentation
        let active = (0..presentations).map(|_| b.flag()).collect::<Result<Vec<_>>>()?;
        b.skip(8 * active.iter().filter(|a| **a).count())?;
        if b.flag()? {
            b.skip(2)?;
            let bits = (b.read(2)? + 1) * 4;
            for _ in 0..b.read(2)? + 1 {
                mix_channels.push(speakers_in(b.read(bits)?));
            }
            mixes = true;
        }
    }
    let asset_size = b.read(size_bits)? as usize + 1;
    b.skip((assets - 1) * size_bits as usize)?;
    let asset = data.get(header_size..header_size + asset_size).ok_or(Error::Truncated)?;
    let lossless = descriptor(&mut b, asset, fixed, mixes, &mix_channels, size_bits)?;
    Ok((size, lossless))
}

/// How many speakers a mask has (table 7-10): some of its bits are for two
fn speakers_in(mask: u32) -> usize {
    (mask.count_ones() + (mask & 0xae66).count_ones()) as usize
}

fn descriptor<'a>(
    b: &mut BitReader<'_>,
    asset: &'a [u8],
    fixed: bool,
    mixes: bool,
    mix_channels: &[usize],
    size_bits: u32,
) -> Result<Option<Lossless<'a>>> {
    b.skip(9 + 3)?;
    let mut speakers = true;
    let (mut channels, mut stereo, mut six) = (0, false, false);
    if fixed {
        if b.flag()? {
            b.skip(4)?;
        }
        if b.flag()? {
            b.skip(24)?;
        }
        if b.flag()? {
            let text = b.read(10)? as usize + 1;
            b.skip(8 * text)?;
        }
        b.skip(5 + 4)?;
        channels = b.read(8)? as usize + 1;
        speakers = b.flag()?;
        if speakers {
            stereo = channels > 2 && b.flag()?;
            six = channels > 6 && b.flag()?;
            let mut mask_bits = 0;
            if b.flag()? {
                mask_bits = (b.read(2)? + 1) * 4;
                b.skip(mask_bits as usize)?;
            }
            let sets = b.read(3)?;
            let layouts = (0..sets).map(|_| b.read(mask_bits)).collect::<Result<Vec<_>>>()?;
            for layout in layouts {
                let from = b.read(5)? + 1;
                for _ in 0..speakers_in(layout) {
                    let mask = b.read(from)?;
                    b.skip(5 * mask.count_ones() as usize)?;
                }
            }
        } else {
            b.skip(3)?;
        }
    }
    let range = b.flag()?;
    if range {
        b.skip(8)?;
    }
    if b.flag()? {
        b.skip(5)?;
    }
    if range && stereo {
        b.skip(8)?;
    }
    if mixes && b.flag()? {
        b.skip(1 + 6)?;
        let control = b.read(2)?;
        b.skip(if control < 3 { 3 } else { 8 })?;
        let each = b.flag()?;
        for count in mix_channels {
            b.skip(6 * if each { *count } else { 1 })?;
        }
        for count in mix_channels {
            for channels in [Some(channels), six.then_some(6), stereo.then_some(2)].into_iter().flatten() {
                for _ in 0..channels {
                    let mask = b.read(*count as u32)?;
                    b.skip(6 * mask.count_ones() as usize)?;
                }
            }
        }
    }

    let mode = b.read(2)?;
    let mut components = XLL;
    let mut before = 0;
    if mode == 0 {
        components = b.read(12)?;
        if components & EXTENSION_CORE != 0 {
            before += b.read(14)? as usize + 1;
            if b.flag()? {
                b.skip(2)?;
            }
        }
        for (part, bits) in [(XBR, 14), (XXCH, 14), (X96, 12)] {
            if components & part != 0 {
                before += b.read(bits)? as usize + 1;
            }
        }
        if components & LBR != 0 {
            before += b.read(14)? as usize + 1;
            if b.flag()? {
                b.skip(2)?;
            }
        }
    }
    if mode > 1 || components & XLL == 0 {
        return Ok(None);
    }
    let size = b.read(size_bits)? as usize + 1;
    let mut sync = None;
    if b.flag()? {
        b.skip(4)?;
        let bits = b.read(5)? + 1;
        let delay = b.read(bits)? as usize;
        sync = Some((b.read(size_bits)? as usize, delay));
    }
    if mode == 0 {
        // The two reserved ones
        b.skip(16 * (components >> 10 & 3).count_ones() as usize)?;
    }
    let stream = b.read(3)?;
    let data = asset.get(before..before + size).ok_or(Error::Truncated)?;
    Ok(Some(Lossless { data, sync, speakers, components, stream }))
}
