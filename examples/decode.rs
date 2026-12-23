//! Decodes a raw AC-3 or E-AC-3 file to WAV, in 32-bit floating point:
//!
//! ```sh
//! cargo run --release --example decode -- song.ac3 song.wav
//! ```

use nepantla_codecs::ac3::{AccessUnits, Decoder};
use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    let [_, input, output] = args.as_slice() else { return Err("usage: decode INPUT.ac3 OUTPUT.wav".into()) };
    let data = std::fs::read(input)?;
    let mut decoder = Decoder::new();
    let (mut samples, mut format, mut damaged) = (Vec::new(), None, 0);
    for unit in AccessUnits::new(&data) {
        match decoder.decode(unit) {
            Ok(audio) => {
                format.get_or_insert((audio.sample_rate(), audio.channels()));
                samples.extend_from_slice(audio.samples());
            }
            Err(error) => {
                eprintln!("a frame could not be decoded: {error}");
                damaged += 1;
            }
        }
    }
    let (rate, channels) = format.ok_or("there is no AC-3 in that file")?;
    println!(
        "{rate} Hz, {channels:?}, {:.2} s, {damaged} damaged",
        samples.len() as f64 / channels.count() as f64 / rate as f64
    );
    std::fs::write(output, wav(rate, channels.count() as u16, channels.bits(), &samples))?;
    Ok(())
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
