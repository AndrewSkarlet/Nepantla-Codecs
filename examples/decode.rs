//! Decodes a raw file to WAV, in 32-bit floating point. It knows which format it is by its first bytes:
//!
//! ```sh
//! cargo run --release --example decode -- song.dts song.wav
//! ```
//!
//! Most DTS files also need the two tables that the standard leaves out (see `dts::Codebooks`): they go in a file that
//! is the third argument.

use nepantla_codecs::{ac3, adpcm, amr, dts, musepack, speex, AudioBuffer, Channels, Result};

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let [_, input, output, tables @ ..] = args.as_slice() else {
        return Err("usage: decode INPUT OUTPUT.wav [DTS_TABLES]".into());
    };
    let data = std::fs::read(input)?;
    let mut song = Song::default();
    if let Some(packing) = dts::Packing::detect(&data) {
        let mut decoder = dts::Decoder::new();
        if let Some(tables) = tables.first() {
            let tables = dts::Codebooks::from_bytes(&std::fs::read(tables)?).ok_or("those are not the tables")?;
            decoder.set_codebooks(tables.into());
        }
        for frame in dts::Frames::new(&packing.unpack(&data)) {
            song.add(decoder.decode(frame));
        }
    } else if data.starts_with(b"MP+") || data.starts_with(b"MPCK") || data.starts_with(b"ID3") {
        let mut reader = musepack::Reader::open(std::io::Cursor::new(&data))?;
        while let Some(frame) = reader.next_frame().transpose() {
            song.add(frame);
        }
    } else if data.starts_with(b"OggS") {
        let mut reader = speex::Reader::open(std::io::Cursor::new(&data))?;
        while let Some(frame) = reader.next_frame().transpose() {
            song.add(frame);
        }
    } else if data.starts_with(b"RIFF") {
        let mut reader = adpcm::Reader::open(std::io::Cursor::new(&data))?;
        while let Some(frame) = reader.next_frame().transpose() {
            song.add(frame);
        }
    } else if data.starts_with(b"#!AMR") {
        let mut reader = amr::Reader::open(std::io::Cursor::new(&data))?;
        while let Some(frame) = reader.next_frame().transpose() {
            song.add(frame);
        }
    } else {
        let mut decoder = ac3::Decoder::new();
        for unit in ac3::AccessUnits::new(&data) {
            song.add(decoder.decode(unit));
        }
    }
    let (rate, channels) = song.format.ok_or("there is nothing to decode in that file")?;
    let (count, damaged) = (channels.count(), song.damaged);
    let seconds = song.samples.len() as f64 / count as f64 / rate as f64;
    println!("{rate} Hz, {channels:?}, {seconds:.2} s, {damaged} damaged");
    std::fs::write(output, wav(rate, count as u16, channels.bits(), &song.samples))?;
    Ok(())
}

#[derive(Default)]
struct Song {
    format: Option<(u32, Channels)>,
    samples: Vec<f32>,
    damaged: usize,
}

impl Song {
    fn add(&mut self, frame: Result<&AudioBuffer>) {
        match frame {
            Ok(audio) => {
                self.format.get_or_insert((audio.sample_rate(), audio.channels()));
                self.samples.extend_from_slice(audio.samples());
            }
            Err(error) => {
                eprintln!("a frame could not be decoded: {error}");
                self.damaged += 1;
            }
        }
    }
}

/// A WAV with the position of its channels (`WAVE_FORMAT_EXTENSIBLE`)
fn wav(rate: u32, channels: u16, mask: u32, samples: &[f32]) -> Vec<u8> {
    let size = samples.len() as u32 * 4;
    let mut w = Vec::with_capacity(size as usize + 68);
    w.extend(b"RIFF");
    w.extend((60 + size).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(40u32.to_le_bytes());
    w.extend(0xfffeu16.to_le_bytes());
    w.extend(channels.to_le_bytes());
    w.extend(rate.to_le_bytes());
    w.extend((rate * channels as u32 * 4).to_le_bytes());
    for n in [channels * 4, 32, 22, 32] {
        w.extend(n.to_le_bytes());
    }
    w.extend(mask.to_le_bytes());
    w.extend([3, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]);
    w.extend(b"data");
    w.extend(size.to_le_bytes());
    samples.iter().for_each(|s| w.extend(s.to_le_bytes()));
    w
}
