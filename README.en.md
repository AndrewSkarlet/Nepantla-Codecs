# Nepantla Codecs

Audio decoders in pure Rust: no dependencies, no C and no `unsafe`. They were born for
[Nepantla](https://github.com/AndrewSkarlet/Nepantla), a music player for Android, and any program can use them.

*[Léelo en español](README.md)*

| Format | What it decodes | Where it comes from |
|---|---|---|
| AC-3 (Dolby Digital) | Everything, from mono to 5.1 | ETSI TS 102 366 |
| E-AC-3 (Dolby Digital Plus) | From mono to 7.1 and more, with coupling, spectral extension and the hybrid transform | ETSI TS 102 366, annex E |

On the way: DTS and DTS-HD, Musepack, Speex and AMR.

## Using it

```toml
[dependencies]
nepantla-codecs = { git = "https://github.com/AndrewSkarlet/Nepantla-Codecs" }
```

A raw file (`.ac3`, `.eac3`):

```rust
use nepantla_codecs::ac3::{AccessUnits, Decoder};

let data = std::fs::read("song.ac3")?;
let mut decoder = Decoder::new();
for unit in AccessUnits::new(&data) {
    let audio = decoder.decode(unit)?;
    // audio.samples(): interleaved f32, in the order of audio.channels()
}
```

Inside a container (Matroska, MP4), each packet goes to `decode` as it is. After a jump to another place, `reset`.

To listen to a file as a WAV:

```sh
cargo run --release --example decode -- song.ac3 song.wav
```

## Good to know

- **Dynamic range.** Files can ask for the loud parts to be lower and the quiet ones louder. It is applied, because the
  standard says so. To hear the original mix:

  ```rust
  Decoder::with_options(Options { dynamic_range_control: 0.0, ..Default::default() })
  ```

- **Level of the dialogue.** `FrameHeader::dialogue_level` has it, but it is not applied.
- **Channels.** All of them come out, with no mix to stereo, in the order of a WAV file.
- **Damaged data.** A frame with a wrong check sum is an error, and the next one goes on. No file should ever cause a
  `panic`: if one does, it is a bug.
- **What is missing.** The processing of the noise before transients (E.2.7), which is an optional improvement. Atmos
  objects are not decoded: the 5.1 or 7.1 mix that goes with them is.

## How it is made

- Written from the public standards; the comments say which clause each thing comes from. There is no GPL or LGPL code.
- Compared with ffmpeg, only as a separate program, and with a file decoded by Nero. Without the random noise that the
  standard asks for, AC-3 matches ffmpeg from 90 to 140 dB below the audio. `tools/compare.py` does it with your files.
- Enhanced coupling of E-AC-3, the phase flags of coupling and the bit allocation deltas follow the standard, but I found
  no file that uses them to check them.

```sh
cargo test
```

## Licence

[MPL-2.0](LICENSE): you can use it in programs of any licence, closed ones too; changes to these files are published
under the same licence. The licence is about the code: it says nothing about the patents there may be in your country.

Dolby, Dolby Digital and Dolby Digital Plus are trademarks of Dolby Laboratories, which has nothing to do with this
project.
