// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The Ogg container (RFC 3533), page by page: where the pages that are whole end, which is what is needed to use a file
//! that is cut short, as a download that did not finish, and where each song of a file with several of them starts.

use std::io::{Read, Seek};

use crate::source::Source;
use crate::Result;

/// The longest page there can be
const LONGEST: usize = 27 + 255 + 255 * 255;

/// A page of the stream
#[derive(Debug, PartialEq)]
pub(crate) struct Page {
    /// The packets that end in this page
    pub packets: Vec<Vec<u8>>,
    /// The position after them, if there is any
    pub granule: Option<u64>,
    /// It is the last one of the stream
    pub last: bool,
}

/// Where a stream ends
#[derive(Debug, PartialEq)]
pub(crate) struct End {
    /// The last position
    pub granule: u64,
    /// The one before, if it is not the only one, and how many packets there are between them
    pub before: Option<u64>,
    pub packets: u64,
}

/// One of the streams of a file
pub(crate) struct Ogg<R> {
    source: Source<R>,
    serial: u32,
    /// Where the next page is
    position: u64,
    /// The start of a packet that goes on in the next page
    partial: Option<Vec<u8>>,
}

struct RawPage {
    start: u64,
    end: u64,
    flags: u8,
    granule: Option<u64>,
    serial: u32,
    segments: Vec<u8>,
}

const CONTINUED: u8 = 1;
const FIRST: u8 = 2;
const LAST: u8 = 4;

impl<R: Read + Seek> Ogg<R> {
    /// Finds the first stream whose first packet is of the right kind. The next page is the one with that packet
    pub fn open(reader: R, right: impl Fn(&[u8]) -> bool) -> Result<Option<Self>> {
        let mut source = Source::new(reader);
        let mut position = 0;
        // All the first pages go before the others
        while let Some(page) = find(&mut source, position, LONGEST as u64)? {
            if page.flags & FIRST == 0 {
                break;
            }
            let data = page.start + 27 + page.segments.len() as u64;
            if right(source.bytes(data, (page.end - data) as usize)?) {
                return Ok(Some(Self { source, serial: page.serial, position: page.start, partial: None }));
            }
            position = page.end;
        }
        Ok(None)
    }

    /// The next page with something of this stream, or `None` at the end
    pub fn next_page(&mut self) -> Result<Option<Page>> {
        loop {
            let Some(raw) = find(&mut self.source, self.position, u64::MAX)? else { return Ok(None) };
            if raw.serial != self.serial {
                // After its last page there can be another one, which is not of this song
                self.position = raw.end;
                continue;
            }
            if raw.start != self.position && self.position != 0 {
                // Something was lost in the middle
                self.partial = None;
            }
            self.position = raw.end;
            let data_start = raw.start + 27 + raw.segments.len() as u64;
            let data = self.source.bytes(data_start, (raw.end - data_start) as usize)?;
            // The end of a packet whose start is not known is not a packet
            let continued = raw.flags & CONTINUED != 0;
            let mut current = self.partial.take().filter(|_| continued);
            let mut known = current.is_some() || !continued;
            let mut packets = Vec::new();
            let mut at = 0;
            for size in &raw.segments {
                let size = *size as usize;
                current.get_or_insert_with(Vec::new).extend(&data[at..at + size]);
                at += size;
                if size < 255 {
                    let packet = current.take().unwrap_or_default();
                    if known {
                        packets.push(packet);
                    }
                    known = true;
                }
            }
            self.partial = current.filter(|_| known);
            return Ok(Some(Page { packets, granule: raw.granule, last: raw.flags & LAST != 0 }));
        }
    }

    /// Where the next page is
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Goes back to a place that [`position`](Self::position) gave
    pub fn go_to(&mut self, position: u64) {
        self.position = position;
        self.partial = None;
    }

    /// The end of the stream, or `None` if no page says where it is
    pub fn end(&mut self) -> Result<Option<End>> {
        let length = self.source.length()?;
        // Most of the times it is in the last pages of the file, but other streams can go after it
        for back in [2 * LONGEST as u64, 16 * LONGEST as u64, length] {
            let mut end: Option<End> = None;
            let (mut packets, mut before) = (0, None);
            let mut position = length.saturating_sub(back);
            while let Some(page) = find(&mut self.source, position, u64::MAX)? {
                position = page.end;
                if page.serial != self.serial {
                    continue;
                }
                packets += page.segments.iter().filter(|size| **size < 255).count() as u64;
                if let Some(granule) = page.granule {
                    end = Some(End { granule, before, packets });
                    (packets, before) = (0, Some(granule));
                }
            }
            if back >= length || end.as_ref().is_some_and(|end| end.before.is_some()) {
                return Ok(end);
            }
        }
        Ok(None)
    }

    /// Goes to the last page that is after a granule not higher than `target`, starting from `from`, and gives that
    /// granule: the first packets of the next page come after it. `None` if there is no such page
    pub fn seek(&mut self, target: u64, from: u64) -> Result<Option<u64>> {
        let (mut low, mut high) = (from, self.source.length()?);
        let mut found = None;
        while high - low > 2 * LONGEST as u64 {
            let middle = low + (high - low) / 2;
            match self.next_granule(middle, high)? {
                Some((end, granule)) if granule <= target => (low, found) = (end, Some(granule)),
                _ => high = middle,
            }
        }
        while let Some((end, granule)) = self.next_granule(low, u64::MAX)? {
            if granule > target {
                break;
            }
            (low, found) = (end, Some(granule));
        }
        self.go_to(low);
        Ok(found)
    }

    /// The first page from `position` on, and before `limit`, where a packet ends: where the page ends, and its granule
    fn next_granule(&mut self, mut position: u64, limit: u64) -> Result<Option<(u64, u64)>> {
        while let Some(page) = find(&mut self.source, position, limit.saturating_sub(position))? {
            if let Some(granule) = page.granule.filter(|_| page.serial == self.serial) {
                return Ok(Some((page.end, granule)));
            }
            position = page.end;
        }
        Ok(None)
    }
}

/// The last page of a file that is whole
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LastPage {
    /// Where it ends. What comes after it is a part of a page, or something that is not Ogg
    pub end: u64,
    /// It says that it is the last one of its stream. If not, the file is cut short
    pub ends_the_stream: bool,
}

/// Finds the last whole page of a file. `None` if it is not an Ogg
pub fn last_page<R: Read + Seek>(reader: R) -> Result<Option<LastPage>> {
    let mut source = Source::new(reader);
    if source.bytes(0, 4)? != b"OggS" {
        return Ok(None);
    }
    let length = source.length()?;
    for back in [2 * LONGEST as u64, 16 * LONGEST as u64, length] {
        let (mut last, mut position) = (None, length.saturating_sub(back));
        while let Some(page) = find(&mut source, position, u64::MAX)? {
            position = page.end;
            last = Some(LastPage { end: page.end, ends_the_stream: page.flags & LAST != 0 });
        }
        if last.is_some() || back >= length {
            return Ok(last);
        }
    }
    Ok(None)
}

/// Where each part of a file starts, if it has several one after another (what the RFC calls *chaining*, as the recordings of
/// a radio or some files that were put together). With only one, it is only the start.
///
/// All the pages are looked at only if the last one is not of one of the first streams. When all the parts have the same
/// serial number, which is not allowed, only the first one is given.
pub fn parts<R: Read + Seek>(reader: R) -> Result<Vec<u64>> {
    let mut source = Source::new(reader);
    let (mut parts, mut serials) = (vec![0], Vec::new());
    let mut position = 0;
    while let Some(page) = find(&mut source, position, LONGEST as u64)?.filter(|page| page.flags & FIRST != 0) {
        serials.push(page.serial);
        position = page.end;
    }
    let length = source.length()?;
    let (mut last, mut at) = (None, length.saturating_sub(2 * LONGEST as u64));
    while let Some(page) = find(&mut source, at, u64::MAX)? {
        (last, at) = (Some(page.serial), page.end);
    }
    if last.map_or(true, |last| serials.contains(&last)) {
        return Ok(parts);
    }
    // The first pages of all the streams of a part go together
    let mut before_was_first = true;
    while let Some(page) = find(&mut source, position, u64::MAX)? {
        let first = page.flags & FIRST != 0;
        if first && !before_was_first {
            parts.push(page.start);
        }
        (before_was_first, position) = (first, page.end);
    }
    Ok(parts)
}

/// The first whole page that starts between `position` and `within` bytes later
fn find<R: Read + Seek>(source: &mut Source<R>, mut position: u64, within: u64) -> Result<Option<RawPage>> {
    let limit = position.saturating_add(within);
    while position < limit {
        let data = source.bytes(position, LONGEST)?;
        if data.len() < 27 {
            return Ok(None);
        }
        if let Some(page) = parse(data, position) {
            return Ok(Some(page));
        }
        let next = data[1..].windows(4).position(|w| w == b"OggS");
        position += next.map_or(data.len() - 3, |next| next + 1) as u64;
    }
    Ok(None)
}

fn parse(data: &[u8], start: u64) -> Option<RawPage> {
    if !data.starts_with(b"OggS") || data[4] != 0 {
        return None;
    }
    let number = |from: usize| u32::from_le_bytes([data[from], data[from + 1], data[from + 2], data[from + 3]]);
    let segments = data.get(27..27 + data[26] as usize)?.to_vec();
    let size = 27 + segments.len() + segments.iter().map(|s| *s as usize).sum::<usize>();
    let page = data.get(..size)?;
    if crc(page) != number(22) {
        return None;
    }
    // All ones: no packet ends in this page
    let granule = number(6) as u64 | (number(10) as u64) << 32;
    Some(RawPage {
        start,
        end: start + size as u64,
        flags: data[5],
        granule: Some(granule).filter(|granule| *granule <= i64::MAX as u64),
        serial: number(14),
        segments,
    })
}

/// The check sum of a page, as if the one that it has were zeros
fn crc(page: &[u8]) -> u32 {
    page.iter().enumerate().fold(0, |crc, (i, byte)| {
        let byte = if (22..26).contains(&i) { 0 } else { *byte };
        crc << 8 ^ CRC[(crc >> 24) as usize ^ byte as usize]
    })
}

const CRC: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            crc = crc << 1 ^ if crc >> 31 != 0 { 0x04c1_1db7 } else { 0 };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

/// Writes a page, for the tests
#[cfg(test)]
pub(crate) fn page(serial: u32, flags: u8, granule: u64, packets: &[&[u8]], goes_on: bool) -> Vec<u8> {
    let mut segments = Vec::new();
    for (i, packet) in packets.iter().enumerate() {
        segments.extend(std::iter::repeat_n(255, packet.len() / 255));
        if !goes_on || i + 1 < packets.len() {
            segments.push((packet.len() % 255) as u8);
        }
    }
    let mut page = b"OggS\0".to_vec();
    page.push(flags);
    page.extend(granule.to_le_bytes());
    page.extend(serial.to_le_bytes());
    page.extend([0; 8]);
    page.push(segments.len() as u8);
    page.extend(segments);
    page.extend(packets.concat());
    let crc = crc(&page);
    page[22..26].copy_from_slice(&crc.to_le_bytes());
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn file() -> (Vec<u8>, u64) {
        let long = vec![7u8; 255 * 3];
        let mut data = b"rubbish".to_vec();
        data.extend(page(1, FIRST, 0, &[b"other"], false));
        data.extend(page(5, FIRST, 0, &[b"mine"], false));
        data.extend(page(5, 0, 0, &[b"comments", b"", b"a"], false));
        let start = data.len() as u64;
        for i in 1..400u64 {
            data.extend(page(1, 0, i, &[&[i as u8; 300]], false));
            data.extend(page(5, 0, i * 10, &[&[i as u8; 200], &[1, 2], &[3; 255 * 2]], false));
        }
        data.extend(page(5, 0, u64::MAX, &[&long], true));
        data.extend(page(5, CONTINUED, 5000, &[b"end", b"next"], false));
        data.extend(page(5, LAST, 5001, &[b"last"], false));
        data.extend(page(1, LAST, 5001, &[b"other"], false));
        (data, start)
    }

    #[test]
    fn it_finds_each_part() {
        let part = |serials: &[u32], pages: u64| {
            let mut data = Vec::new();
            serials.iter().for_each(|s| data.extend(page(*s, FIRST, 0, &[b"head"], false)));
            for i in 1..=pages {
                serials.iter().for_each(|s| data.extend(page(*s, 0, i, &[&[i as u8; 700]], false)));
            }
            serials.iter().for_each(|s| data.extend(page(*s, LAST, pages, &[b"end"], false)));
            data
        };
        let (a, b, c) = (part(&[1, 2], 300), part(&[3], 1), part(&[4, 5], 200));
        let all = [&a[..], &b, &c].concat();
        let places = vec![0, a.len() as u64, (a.len() + b.len()) as u64];
        assert_eq!(parts(Cursor::new(&all)), Ok(places.clone()));
        assert_eq!(parts(Cursor::new(&a)), Ok(vec![0]));
        // Cut short, and with something between two of them
        assert_eq!(parts(Cursor::new(&all[..all.len() - 5000])), Ok(places));
        let far = [&a[..], &[7; 100], &c].concat();
        assert_eq!(parts(Cursor::new(&far)), Ok(vec![0, a.len() as u64 + 100]));
        assert_eq!(parts(Cursor::new(b"other thing")), Ok(vec![0]));
    }

    fn open(data: Vec<u8>) -> Ogg<Cursor<Vec<u8>>> {
        Ogg::open(Cursor::new(data), |packet| packet == b"mine").unwrap().unwrap()
    }

    #[test]
    fn it_reads_one_of_the_streams() {
        let (data, _) = file();
        let mut ogg = open(data);
        assert_eq!(ogg.end(), Ok(Some(End { granule: 5001, before: Some(5000), packets: 1 })));
        let first = Page { packets: vec![b"mine".to_vec()], granule: Some(0), last: false };
        assert_eq!(ogg.next_page(), Ok(Some(first)));
        let packets = ogg.next_page().unwrap().unwrap().packets;
        assert_eq!(packets, [&b"comments"[..], b"", b"a"]);
        for i in 1..400u64 {
            let page = ogg.next_page().unwrap().unwrap();
            assert_eq!((page.granule, page.packets.len(), page.packets[2].len()), (Some(i * 10), 3, 510));
        }
        assert_eq!(ogg.next_page().unwrap().unwrap(), Page { packets: vec![], granule: None, last: false });
        let page = ogg.next_page().unwrap().unwrap();
        assert_eq!((page.packets[0].len(), &page.packets[1][..]), (255 * 3 + 3, &b"next"[..]));
        assert!(ogg.next_page().unwrap().unwrap().last);
        assert_eq!(ogg.next_page(), Ok(None));
        assert!(Ogg::open(Cursor::new(file().0), |packet| packet == b"a").unwrap().is_none());
    }

    #[test]
    fn a_seek_goes_to_the_page_after_a_granule() {
        let (data, start) = file();
        let mut ogg = open(data);
        for target in [0, 9, 10, 11, 1234, 3990, 4999, 5000, 9999] {
            let found = ogg.seek(target, start).unwrap();
            let expected = match target {
                0..=9 => None,
                10..=4999 => Some((target / 10 * 10).min(3990)),
                5000 => Some(5000),
                _ => Some(5001),
            };
            assert_eq!(found, expected, "{target}");
            let next = ogg.next_page().unwrap().map(|page| page.packets.len());
            assert_eq!(
                next,
                if target > 5000 {
                    None
                } else if (3990..5000).contains(&target) {
                    Some(0)
                } else if target == 5000 {
                    Some(1)
                } else {
                    Some(3)
                }
            );
        }
    }

    #[test]
    fn a_damaged_page_is_skipped() {
        let (mut data, start) = file();
        data[start as usize + 400] ^= 1;
        let mut ogg = open(data);
        ogg.next_page().unwrap();
        ogg.next_page().unwrap();
        assert_eq!(ogg.next_page().unwrap().unwrap().granule, Some(20));
    }

    #[test]
    fn it_finds_the_last_whole_page() {
        let data = file().0.split_off(b"rubbish".len());
        let whole = last_page(Cursor::new(&data)).unwrap().unwrap();
        assert_eq!(whole, LastPage { end: data.len() as u64, ends_the_stream: true });
        // With something after it, and without a part of it
        let more = [&data[..], &[7; 3000]].concat();
        assert_eq!(last_page(Cursor::new(&more)), Ok(Some(whole)));
        let cut = last_page(Cursor::new(&data[..data.len() - 1])).unwrap().unwrap();
        assert!(cut.end < whole.end && cut.ends_the_stream, "the last one of the other stream");
        assert_eq!(last_page(Cursor::new(&data[..cut.end as usize])), Ok(Some(cut)));
        let shorter = last_page(Cursor::new(&data[..cut.end as usize - 1])).unwrap().unwrap();
        assert!(shorter.end < cut.end && !shorter.ends_the_stream);
        assert_eq!(last_page(Cursor::new(b"OggS")), Ok(None));
        assert_eq!(last_page(Cursor::new([0; 100])), Ok(None));
    }
}
