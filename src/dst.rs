// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! DST (Direct Stream Transfer), the compression without loss of the Super Audio CD: one-bit audio goes in and comes out.
//!
//! **Not finished.** The frames with segments, or with a table of only one entry, give [`Error::Unsupported`].
//!
//! The standard is ISO/IEC 14496-3, subpart 10, and this was not written with it at hand. The sources are the notes of
//! someone who read it, the patent US 6,348,879 (expired), which describes the head of a frame, and the frames of two files.
//! What is marked as measured comes from those frames, or from others made for it and decoded with ffmpeg: of all that was
//! tried, it is the only one that gives the right bits.
//!
//! ```no_run
//! use nepantla_codecs::dst::Decoder;
//!
//! # let frames: Vec<Vec<u8>> = Vec::new();
//! let mut decoder = Decoder::new(2, 4704);
//! for frame in &frames {
//!     let dsd = decoder.decode(frame)?;
//!     println!("{} bytes of DSD", dsd.len());
//! }
//! # Ok::<(), nepantla_codecs::Error>(())
//! ```

use crate::bits::BitReader;
use crate::{Error, Result};

/// Coefficients in the longest filter
const LONGEST_FILTER: usize = 128;

/// Probabilities in the longest table
const LONGEST_TABLE: usize = 64;

/// The bits before the first one of a frame, with the latest in the lowest place: 0, 1, 0, 1... Measured
const BEFORE: u128 = u128::MAX / 3 * 2;

/// How the values of a filter are predicted from the ones before, the latest first, in 1/8 and with the opposite sign. The
/// notes have the numbers, and that they are these for each form is measured
const FILTER_FORMS: [&[i32]; 3] = [&[-8], &[-16, 8], &[-9, -5, 6]];
const TABLE_FORMS: [&[i32]; 3] = [&[-8], &[-16, 8], &[-24, 24, -8]];

/// The size of the interval at the start of a frame. Measured, like all the arithmetic decoder
const WHOLE: u32 = 4095;

/// How far from the end of the data the audio can end, in bits. In the frames that were measured it ends from 7 before to 12
/// after, and there can be zeros at the end that are not written. In damaged ones, it is almost always hundreds or thousands
const NEAR_END: usize = 64;

/// Decodes frames, each one on its own
#[derive(Clone, Debug)]
pub struct Decoder {
    channels: usize,
    frame_bytes: usize,
    output: Vec<u8>,
}

impl Decoder {
    /// `frame_bytes` are those of one channel in a frame that is not compressed: 4704 in a Super Audio CD, which are 1/75 of a
    /// second at 2.8224 MHz
    pub fn new(channels: usize, frame_bytes: usize) -> Self {
        Self { channels, frame_bytes, output: Vec::new() }
    }

    /// The DSD of a frame: a byte of each channel in turn, with the first sample in the highest bit
    pub fn decode(&mut self, frame: &[u8]) -> Result<&[u8]> {
        let mut bits = BitReader::new(frame);
        self.output.clear();
        if !bits.flag()? {
            if bits.read(7)? != 0 {
                return Err(Error::Invalid("the filling of a DST frame is not zero"));
            }
            let data = frame.get(1..1 + self.channels * self.frame_bytes).ok_or(Error::Truncated)?;
            self.output.extend_from_slice(data);
            return Ok(&self.output);
        }
        let head = Head::read(&mut bits, self.channels)?;
        self.output.resize(self.channels * self.frame_bytes, 0);
        let mut coded = Arithmetic::new(frame, frame.len() * 8 - bits.left())?;

        // One bit that is not audio, and its value is not used. Its probability is in the first coefficient: the seven lowest
        // bits, in the opposite order. Measured with five different coefficients
        let first = head.filters[0].first;
        coded.decode((((first & 0x7f) as u32).reverse_bits() >> 25) + 1);

        let mut voices: Vec<Voice> = (0..self.channels)
            .map(|i| {
                let filter = &head.filters[head.filter_of[i]];
                let half = if head.half[i] { filter.order } else { 0 };
                Voice { filter, table: &head.tables[head.table_of[i]], half, past: BEFORE }
            })
            .collect();
        for (i, bytes) in self.output.chunks_exact_mut(self.channels).enumerate() {
            for sample in i * 8..i * 8 + 8 {
                for voice in &mut voices {
                    let sum = voice.filter.predict(voice.past);
                    let size = (sum.unsigned_abs() as usize >> 3).min(LONGEST_TABLE - 1);
                    let failure = if sample < voice.half { 128 } else { voice.table[size] };
                    let value = (sum >= 0) != coded.decode(failure);
                    voice.past = voice.past << 1 | value as u128;
                }
            }
            for (byte, voice) in bytes.iter_mut().zip(&voices) {
                *byte = voice.past as u8;
            }
        }
        coded.finish()?;
        Ok(&self.output)
    }
}

/// What a channel needs for each sample
struct Voice<'a> {
    filter: &'a Filter,
    table: &'a [u32; LONGEST_TABLE],
    /// The first samples, which do not use the table
    half: usize,
    /// The samples before, with the latest in the lowest bit
    past: u128,
}

/// What a frame says before its audio
struct Head {
    filters: Vec<Filter>,
    /// Probabilities that a prediction fails, in 1/256. The last one goes on to the end
    tables: Vec<[u32; LONGEST_TABLE]>,
    /// Which one each channel uses
    filter_of: Vec<usize>,
    table_of: Vec<usize>,
    /// Whether the table is not used until there are as many samples as the filter needs
    half: Vec<bool>,
}

impl Head {
    fn read(bits: &mut BitReader, channels: usize) -> Result<Self> {
        if channels == 0 {
            return Err(Error::Invalid("DST without channels"));
        }
        // The order of all this is that of the figure 4 of the patent
        let same_segments = bits.flag()?;
        one_segment(bits, channels)?;
        if !same_segments {
            one_segment(bits, channels)?;
        }
        let same_map = bits.flag()?;
        let filter_of = map(bits, channels)?;
        let table_of = if same_map { filter_of.clone() } else { map(bits, channels)? };
        let half = (0..channels).map(|_| bits.flag()).collect::<Result<_>>()?;

        let count = |of: &[usize]| 0..=of.iter().copied().max().unwrap_or(0);
        let filters = count(&filter_of).map(|_| Filter::read(bits)).collect::<Result<_>>()?;
        let tables = count(&table_of).map(|_| table(bits)).collect::<Result<_>>()?;
        Ok(Self { filters, tables, filter_of, table_of, half })
    }
}

/// Into how many parts each channel is divided. Only one is supported, because how long the others are is not known for sure
fn one_segment(bits: &mut BitReader, channels: usize) -> Result<()> {
    let same = bits.flag()?;
    for _ in 0..if same { 1 } else { channels } {
        if !bits.flag()? {
            return Err(Error::Unsupported("DST with segments"));
        }
    }
    Ok(())
}

/// Which filter or table each channel uses: one that was already used, or the next one
fn map(bits: &mut BitReader, channels: usize) -> Result<Vec<usize>> {
    if bits.flag()? {
        return Ok(vec![0; channels]);
    }
    let mut all = vec![0];
    let mut next = 1usize;
    while all.len() < channels {
        let number = bits.read(usize::BITS - next.leading_zeros())? as usize;
        if number > next {
            return Err(Error::Invalid("a DST filter or table that does not exist"));
        }
        next = next.max(number + 1);
        all.push(number);
    }
    Ok(all)
}

/// The probabilities that go with each size of the prediction
fn table(bits: &mut BitReader) -> Result<[u32; LONGEST_TABLE]> {
    let length = bits.read(6)? + 1;
    if length == 1 {
        // The notes say that nothing else is written and that it is 128, and ffmpeg reads it like any other
        return Err(Error::Unsupported("DST with a table of one entry"));
    }
    let table = values(bits, length as usize, TABLE_FORMS, |bits| Ok(bits.read(7)? as i32 + 1))?;
    if table.iter().any(|x| !(1..=128).contains(x)) {
        return Err(Error::Invalid("a DST probability is out of range"));
    }
    Ok(std::array::from_fn(|i| table[i.min(table.len() - 1)] as u32))
}

/// The numbers of a filter or of a table, which can be compressed. How they are is measured
fn values(
    bits: &mut BitReader,
    length: usize,
    forms: [&[i32]; 3],
    direct: impl Fn(&mut BitReader) -> Result<i32>,
) -> Result<Vec<i32>> {
    if !bits.flag()? {
        return (0..length).map(|_| direct(bits)).collect();
    }
    let form = forms.get(bits.read(2)? as usize).ok_or(Error::Unsupported("DST with an unknown prediction"))?;
    if length < form.len() {
        return Err(Error::Invalid("a DST filter or table is shorter than its prediction"));
    }
    let mut all = (0..form.len()).map(|_| direct(bits)).collect::<Result<Vec<_>>>()?;
    let step = bits.read(3)?;
    while all.len() < length {
        let sum: i32 = form.iter().zip(all.iter().rev()).map(|(a, b)| a * b).sum();
        // A Rice code, and its sign if it is not zero
        let high = bits.zeros()?;
        let size = (high.min(1 << 10) << step | bits.read(step)?) as i32;
        let difference = if size != 0 && bits.flag()? { -size } else { size };
        let value = difference - ((sum + 4) >> 3);
        if !(-256..256).contains(&value) {
            return Err(Error::Invalid("a DST filter or table is out of range"));
        }
        all.push(value);
    }
    Ok(all)
}

struct Filter {
    order: usize,
    first: i32,
    /// What each byte of the past adds, for each value that it can have
    sums: Box<[[i32; 256]; LONGEST_FILTER / 8]>,
}

impl Filter {
    fn read(bits: &mut BitReader) -> Result<Self> {
        let order = bits.read(7)? as usize + 1;
        let mut coefficients = [0; LONGEST_FILTER];
        coefficients[..order].copy_from_slice(&values(bits, order, FILTER_FORMS, |bits| bits.signed(9))?);
        let mut sums = Box::new([[0; 256]; LONGEST_FILTER / 8]);
        for (sums, eight) in sums.iter_mut().zip(coefficients.chunks_exact(8)) {
            // A 0 is -1 and a 1 is +1
            sums[0] = -eight.iter().sum::<i32>();
            for value in 1..256usize {
                sums[value] = sums[value & (value - 1)] + 2 * eight[value.trailing_zeros() as usize];
            }
        }
        Ok(Self { order, first: coefficients[0], sums })
    }

    /// The first coefficient goes with the latest bit
    fn predict(&self, past: u128) -> i32 {
        let bytes = past.to_le_bytes();
        let old: i32 = self.sums[1..].iter().zip(&bytes[1..]).map(|(sums, &byte)| sums[byte as usize]).sum();
        // The latest ones go at the end, because the processor can do the others before it has the bit of the previous sample
        old + self.sums[0][bytes[0] as usize]
    }
}

struct Arithmetic<'a> {
    data: &'a [u8],
    /// The next byte that will be read. It can be after the end, where there are only zeros
    next: usize,
    size: u32,
    /// The twelve bits that are compared with the size, and after them the `ahead` ones that follow
    code: u64,
    ahead: u32,
}

impl<'a> Arithmetic<'a> {
    /// `at` is a position in bits
    fn new(data: &'a [u8], at: usize) -> Result<Self> {
        let mut new = Self { data, next: at / 8, size: WHOLE, code: 0, ahead: 0 };
        new.read_four();
        let start = 32 - at as u32 % 8;
        new.code &= (1 << start) - 1;
        // The first one is not of the code
        new.ahead = start - 13;
        if new.code >> (start - 1) != 0 {
            return Err(Error::Invalid("the audio of a DST frame does not start with a zero"));
        }
        Ok(new)
    }

    fn read_four(&mut self) {
        let mut four = [0; 4];
        let rest = self.data.get(self.next..).unwrap_or(&[]);
        match rest.first_chunk() {
            Some(all) => four = *all,
            None => four[..rest.len()].copy_from_slice(rest),
        }
        self.next += 4;
        self.code = self.code << 32 | u32::from_be_bytes(four) as u64;
        self.ahead += 32;
    }

    /// Whether a prediction failed, which has a probability of `failure` in 256
    #[inline]
    fn decode(&mut self, failure: u32) -> bool {
        // Each time uses 8 bits at most
        if self.ahead < 8 {
            self.read_four();
        }
        // Only the four highest bits of the size count, and they are rounded only if that makes them odd
        let four = self.size >> 8 | self.size >> 7 & 1;
        let failure = four * failure;
        let success = self.size - failure;
        let limit = (success as u64) << self.ahead;
        let failed = self.code >= limit;
        // Without an `if`, because nobody can guess which one it will be
        self.code -= limit & (failed as u64).wrapping_neg();
        self.size = success ^ (success ^ failure) & (failed as u32).wrapping_neg();
        let missing = self.size.leading_zeros() - 20;
        self.size <<= missing;
        self.ahead -= missing;
        failed
    }

    /// Whether it is near the end of the data, once there is nothing else to decode
    fn finish(&self) -> Result<()> {
        let (at, end) = (self.next * 8 - self.ahead as usize, self.data.len() * 8);
        if at > end + NEAR_END {
            Err(Error::Truncated)
        } else if at + NEAR_END < end {
            Err(Error::Invalid("the audio of a DST frame ends before its data"))
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits::BitWriter;

    const FRAME: usize = 4704;

    /// Filters for the two tones, with 32 and 13 coefficients
    const LONG: [i32; 32] = [
        -155, -199, -235, -250, -240, -225, -200, -163, -126, -86, -43, -4, 35, 70, 99, 124, 144, 157, 166, 169, 167,
        160, 150, 136, 120, 103, 84, 66, 47, 31, 18, 8,
    ];
    const SHORT: [i32; 13] = [-243, -250, -238, -144, -74, 28, 99, 146, 174, 158, 136, 90, 48];

    /// A triangle wave as one-bit audio
    fn tone(period: i32, height: i32) -> Vec<u8> {
        let (mut first, mut second) = (0, 0);
        let mut bytes = vec![0; FRAME];
        for n in 0..FRAME * 8 {
            let at = n as i32 % period;
            let wave = height * (4 * at.min(period - at) - period) / period;
            let back = if second >= 0 { 1 << 16 } else { -1 << 16 };
            bytes[n / 8] = bytes[n / 8] << 1 | (second >= 0) as u8;
            first += wave - back;
            second += first - back;
        }
        bytes
    }

    fn interleave(channels: &[&[u8]]) -> Vec<u8> {
        (0..FRAME).flat_map(|i| channels.iter().map(move |x| x[i])).collect()
    }

    /// The opposite of `Arithmetic`
    struct Encoder {
        done: Vec<bool>,
        low: u32,
        size: u32,
    }

    impl Encoder {
        fn encode(&mut self, failed: bool, failure: u32) {
            let failure = (self.size >> 8 | self.size >> 7 & 1) * failure;
            let success = self.size - failure;
            self.size = if failed { failure } else { success };
            self.low += if failed { success } else { 0 };
            if self.low > 0xfff {
                self.low -= 0x1000;
                let zero = self.done.iter().rposition(|x| !x).unwrap();
                self.done[zero..].iter_mut().for_each(|x| *x = !*x);
            }
            while self.size < 0x800 {
                self.done.push(self.low & 0x800 != 0);
                self.low = self.low << 1 & 0xfff;
                self.size <<= 1;
            }
        }
    }

    struct Channel<'a> {
        filter: usize,
        table: usize,
        half: bool,
        audio: &'a [u8],
    }

    /// The numbers of a filter or of a table with one of the forms, or without any, and the step of the Rice code
    type Coded<'a> = (&'a [i32], Option<(usize, u32)>);

    fn put_values(bits: &mut BitWriter, (all, how): Coded, forms: [&[i32]; 3], direct: impl Fn(&mut BitWriter, i32)) {
        bits.put(how.is_some() as u32, 1);
        let Some((form, step)) = how else { return all.iter().for_each(|&x| direct(bits, x)) };
        bits.put(form as u32, 2);
        let form = forms[form];
        all[..form.len()].iter().for_each(|&x| direct(bits, x));
        bits.put(step, 3);
        for i in form.len()..all.len() {
            let sum: i32 = (0..form.len()).map(|k| form[k] * all[i - 1 - k]).sum();
            let difference = all[i] + (sum + 4).div_euclid(8);
            let size = difference.unsigned_abs();
            (0..size >> step).for_each(|_| bits.put(0, 1));
            bits.put(1, 1);
            bits.put(size % (1 << step), step);
            if size > 0 {
                bits.put((difference < 0) as u32, 1);
            }
        }
    }

    fn encode(filters: &[Coded], tables: &[Coded], channels: &[Channel]) -> Vec<u8> {
        let mut bits = BitWriter::default();
        // Compressed, with one segment for all
        bits.put(0b1111, 4);
        let maps = [channels.iter().map(|x| x.filter).collect::<Vec<_>>(), channels.iter().map(|x| x.table).collect()];
        bits.put((maps[0] == maps[1]) as u32, 1);
        for map in &maps[..if maps[0] == maps[1] { 1 } else { 2 }] {
            let same = map.iter().all(|&x| x == 0);
            bits.put(same as u32, 1);
            for i in 1..if same { 0 } else { map.len() } {
                let next = map[..i].iter().max().unwrap() + 1;
                bits.put(map[i] as u32, next.ilog2() + 1);
            }
        }
        channels.iter().for_each(|x| bits.put(x.half as u32, 1));
        for &filter in filters {
            bits.put(filter.0.len() as u32 - 1, 7);
            put_values(&mut bits, filter, FILTER_FORMS, |bits, x| bits.put_signed(x, 9));
        }
        for &table in tables {
            bits.put(table.0.len() as u32 - 1, 6);
            put_values(&mut bits, table, TABLE_FORMS, |bits, x| bits.put(x as u32 - 1, 7));
        }

        let mut coder = Encoder { done: vec![false], low: 0, size: 4095 };
        let first = (0..7).map(|i| (filters[0].0[0] as u32 >> i & 1) << (6 - i)).sum::<u32>();
        coder.encode(false, first + 1);
        let bit = |channel: &Channel, n: usize| channel.audio[n / 8] >> (7 - n % 8) & 1 == 1;
        for n in 0..FRAME * 8 {
            for channel in channels {
                let filter = filters[channel.filter].0;
                let past = |k: usize| if n > k { bit(channel, n - 1 - k) } else { (k - n) % 2 == 1 };
                let sum: i32 = filter.iter().enumerate().map(|(k, x)| if past(k) { *x } else { -x }).sum();
                let table = tables[channel.table].0;
                let failure = if channel.half && n < filter.len() {
                    128
                } else {
                    table[(sum.unsigned_abs() as usize / 8).min(table.len() - 1)] as u32
                };
                coder.encode((sum >= 0) != bit(channel, n), failure);
            }
        }
        coder.done.iter().for_each(|x| bits.put(*x as u32, 1));
        bits.put(coder.low, 12);
        bits.data
    }

    /// Probabilities that go down in a straight line
    fn line(from: i32, length: i32) -> Vec<i32> {
        (0..length).map(|i| (from * (length - i) / length).max(1)).collect()
    }

    /// Five channels with everything that is supported, and what has to come out
    fn frame() -> (Vec<u8>, Vec<u8>) {
        let (a, b) = (tone(2822, 20_000), tone(1601, 9_000));
        let channel = |filter, table, half, audio| Channel { filter, table, half, audio };
        let channels = [
            channel(0, 0, true, &a[..]),
            channel(1, 0, false, &b),
            channel(0, 1, true, &a),
            channel(1, 2, true, &b),
            channel(1, 1, false, &b),
        ];
        let frame = encode(
            &[(&LONG, Some((2, 4))), (&SHORT, None)],
            &[(&line(120, 40), None), (&line(100, 64), Some((2, 1))), (&line(90, 5), Some((1, 3)))],
            &channels,
        );
        (frame, interleave(&channels.map(|x| x.audio)))
    }

    fn sum(data: &[u8]) -> u64 {
        data.iter().fold(0xcbf2_9ce4_8422_2325, |sum, &x| (sum ^ x as u64).wrapping_mul(0x100_0000_01b3))
    }

    #[test]
    fn comes_back_the_same() {
        let (coded, audio) = frame();
        let mut decoder = Decoder::new(5, FRAME);
        for _ in 0..2 {
            assert!(decoder.decode(&coded).unwrap() == audio);
        }
        // The frame that ffmpeg decoded the same, in case the encoder above is wrong in the same way as the decoder
        assert_eq!((coded.len(), sum(&coded)), (15127, 12_248_385_421_160_085_151));
    }

    #[test]
    fn all_the_forms() {
        let audio = tone(1601, 9_000);
        let table = line(120, 17);
        let mut decoder = Decoder::new(1, FRAME);
        let hows = (0..24).map(|i| Some((i / 8, i as u32 % 8))).chain([None]);
        for how in hows {
            let channel = Channel { filter: 0, table: 0, half: true, audio: &audio };
            let coded = encode(&[(&SHORT, how)], &[(&table, how)], &[channel]);
            assert!(decoder.decode(&coded).unwrap() == audio, "{how:?}");
        }
    }

    #[test]
    fn the_end_of_the_data() {
        let (coded, audio) = frame();
        let mut decoder = Decoder::new(5, FRAME);
        // The zeros at the end can be missing or be too many, but not by much
        let zeros = |n: usize| [&coded[..], &vec![0; n]].concat();
        assert!(decoder.decode(&zeros(6)).unwrap() == audio);
        assert!(matches!(decoder.decode(&zeros(20)), Err(Error::Invalid(_))));
        assert_eq!(decoder.decode(&coded[..coded.len() - 20]), Err(Error::Truncated));
        // A frame that is damaged does not come out as if it was not
        let damaged = (0..100).filter(|i| {
            let mut bad = coded.clone();
            bad[1000 + i * 100] ^= 1 << (i % 8);
            decoder.decode(&bad).is_ok()
        });
        assert!(damaged.count() < 10);
    }

    #[test]
    fn not_compressed() {
        let audio = interleave(&[&tone(2822, 20_000), &tone(1601, 9_000)]);
        let mut decoder = Decoder::new(2, FRAME);
        let mut frame = [&[0], &audio[..]].concat();
        assert!(decoder.decode(&frame).unwrap() == audio);
        assert_eq!(decoder.decode(&frame[..FRAME * 2]), Err(Error::Truncated));
        frame[0] = 1;
        assert!(matches!(decoder.decode(&frame), Err(Error::Invalid(_))));
    }

    #[test]
    fn what_is_not_supported_says_so() {
        let mut decoder = Decoder::new(1, FRAME);
        let mut check = |parts: &[(u32, u32)], what| {
            let mut frame = BitWriter::default();
            parts.iter().for_each(|&(value, n)| frame.put(value, n));
            frame.put(0, 32);
            assert_eq!(decoder.decode(&frame.data).map(drop), Err(Error::Unsupported(what)));
        };
        check(&[(0b1110, 4)], "DST with segments");
        // One segment, one map, and a filter with one coefficient
        let (head, filter) = ((0b111_1110, 7), [(0, 8), (200, 9)]);
        check(&[head, (1, 8), (3, 2)], "DST with an unknown prediction");
        check(&[head, filter[0], filter[1], (0, 6)], "DST with a table of one entry");
    }

    #[test]
    fn damaged_frames_do_not_panic() {
        let (coded, audio) = frame();
        let mut decoder = Decoder::new(5, FRAME);
        let mut random = 0x2545_f491_4f6c_dd1du64;
        let mut next = |below: usize| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            (random >> 20) as usize % below
        };
        for i in 0..60 {
            let mut bad = coded.clone();
            // Half of them only where the filters and the tables are
            let reach = if i % 2 == 0 { 200 } else { bad.len() };
            for _ in 0..1 + next(6) {
                bad[next(reach)] = next(256) as u8;
            }
            bad.truncate(if i % 3 == 0 { next(bad.len()) } else { bad.len() });
            let _ = decoder.decode(&bad);
        }
        for i in 0..200 {
            let noise: Vec<u8> = (0..next(300)).map(|n| if n == 0 { 0xfc } else { next(256) as u8 }).collect();
            let _ = Decoder::new(i % 7, FRAME).decode(&noise);
        }
        assert!(decoder.decode(&coded).unwrap() == audio);
    }
}
