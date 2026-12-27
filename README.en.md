# Nepantla Codecs

Audio decoders in pure Rust: no dependencies, no C and no `unsafe`. They were born for
[Nepantla](https://github.com/AndrewSkarlet/Nepantla), a music player for Android, and any program can use them.

This is a first version, 0.1.0, and its interface may change. Nepantla already uses it.

*[Léelo en español](README.md)*

| Format | What it decodes | Where it comes from |
|---|---|---|
| AC-3 (Dolby Digital) | Everything, from mono to 5.1 | ETSI TS 102 366 |
| E-AC-3 (Dolby Digital Plus) | From mono to 7.1 and more, with coupling, spectral extension and the hybrid transform | ETSI TS 102 366, annex E |
| DTS | The core, from mono to 5.1. **Almost every real file needs a table that is not here**: see below | ETSI TS 102 114 |
| DTS-HD Master Audio | Lossless, the same as the original up to 96 kHz, if it has no DTS core. With one, almost | ETSI TS 102 114, clauses 7 and 8 |
| ADPCM | The ones of the IMA and of Microsoft, in WAV, with exact seeks | Microsoft, *Multimedia Data Standards Update* |
| Musepack | Stream versions 7 and 8, with exact seeks and length | Ported to Rust from libmpcdec (BSD) |
| AMR | Narrowband (`.amr`, 8 kHz) and wideband (`.awb`, 16 kHz), also inside a 3GP or MP4, with seeks and the exact length | Ported to Rust from opencore-amr (Apache 2.0) |
| Speex | All its modes, from 8 to 32 kHz and more, mono and stereo, with seeks and the exact length | Ported to Rust from libspeex (BSD) |

And what is needed of some containers and formats that others already decode:

| Module | What for |
|---|---|
| `aac` | Whether AAC is in fact HE-AAC, which many files do not say |
| `matroska` | The tracks and the packets of an MKA, MKV or WebM, with exact seeks, with an index or without it, and also cut short. Also its title, its tags and its cover |
| `mp4` | What the encoder added at the start and at the end of an M4A (its edit list), for songs to follow each other with no gap |
| `mpeg` | The frames of an MP1, MP2 or MP3 and how long it really is, even if it does not say so (VBR without `Xing`) or it is wrong (several files put together), and where each one starts if their format changes |
| `flac` | The frames of FLAC, of 4 to 32 bits, in whole numbers. Also the ones of 32 bits with the channels joined, which need 33 |
| `ogg` | Where the last whole page of an Ogg that is cut short ends, and where each song starts if there are several together |
| `pcm` | Where the samples of an AIFF, a CAF or an RF64 (the WAV of more than 4 GB) are, also if it is cut short |
| `sacd` | The image of a Super Audio CD (`.iso`): the disc, its areas, the tracks with their titles, and the frames of its audio with exact seeks. It does not decode DST: that is in `dst` |
| `dst` | DST, the lossless compression of the Super Audio CD: what comes out of a frame is its DSD bits, not `f32`. Segments and tables of a single entry are missing |

## Using it

```toml
[dependencies]
nepantla-codecs = { git = "https://github.com/AndrewSkarlet/Nepantla-Codecs" }
```

A file (with `ac3::Reader`, `adpcm::Reader`, `amr::Reader`, `musepack::Reader` or `speex::Reader`):

```rust
let mut reader = nepantla_codecs::ac3::Reader::open(std::fs::File::open("song.ac3")?)?;
reader.seek(48_000)?;
while let Some(audio) = reader.next_frame()? {
    // audio.samples(): interleaved f32, in the order of audio.channels()
}
```

Inside a container (Matroska, MP4), each packet goes to `Decoder::decode` as it is. After a jump to another place, `reset`. A raw
`.dts` is opened like that too, and `dts::Frames` finds its frames:

```rust
use nepantla_codecs::dts::{Decoder, Frames};

let data = std::fs::read("song.dts")?;
let mut decoder = Decoder::new();
for frame in Frames::new(&data) {
    let audio = decoder.decode(frame)?;
}
```

To listen to a file as a WAV:

```sh
cargo run --release --example decode -- song.ac3 song.wav
```

To know whether all of a Super Audio CD can be decoded, or to save a part as `.dff` (here, 30 seconds from second 60):

```sh
cargo run --release --example sacd -- disc.iso
cargo run --release --example sacd -- disc.iso part.dff 60 30
```

## Good to know

- **Dynamic range.** Files can ask for the loud parts to be lower and the quiet ones louder. It is applied, because the
  standard says so. To hear the original mix:

  ```rust
  Decoder::with_options(Options { dynamic_range_control: 0.0, ..Default::default() })
  ```

- **Level of the dialogue.** `FrameHeader::dialogue_level` has it, but it is not applied.
- **Channels.** All of them come out, with no mix to stereo, in the order of a WAV file. If an `.ac3` file changes them in the
  middle, as in what is recorded from a broadcast, `ac3::Reader` always gives the same ones: those of the part with the most.
- **Damaged data.** A frame with a wrong check sum is an error, and the next one goes on. No file should ever cause a
  `panic`: if one does, it is a bug.
- **What is missing in AC-3.** The processing of the noise before transients (E.2.7), which is an optional improvement. Atmos
  objects are not decoded: the 5.1 or 7.1 mix that goes with them is.

### DTS

- **The missing table.** The standard describes two tables and leaves them out "due to their size" (D.10): the prediction
  coefficients and the vectors of the highest frequencies. Of 21 files with a core made with DTS encoders, **all 21** use
  the first one. Without it, those frames give `Error::Unsupported`. This library does not have them, because I found no source whose origin is
  clear; whoever has them can give them to the decoder with `set_codebooks`. Files from free encoders, like the one of ffmpeg,
  do not usually need them.
- **DTS-HD Master Audio.** `AudioBuffer::lossless_bits` says whether the samples are exactly the original ones. They are when
  there is no core. When there is one, the lossless part is the difference from *that* core, calculated with whole numbers in a
  way that the standard does not explain: it is some 126 dB below full scale (68 dB in the LFE, which also has a filter that is
  not in the standard).
- **When only the core is heard.** With DTS-ES, DTS 96/24, DTS-HD High Resolution, and Master Audio at a higher rate than its
  core. DTS Express has no core, and is not decoded. Of 192 kHz it gives half, 96 kHz, as the standard allows.
- **In a WAV or a CD**, DTS has its bytes the other way round or goes in words of 14 bits: `Packing` knows them.

### Super Audio CD

- **Where it comes from.** There is no public standard of how these discs are written. `sacd` was worked out from the data of two: one
  all in DST, and a very short one with the stereo not compressed. What those two did not have is not known: tell me if a disc of yours does not open.
- **DST.** Many discs are compressed like this, above all the ones that also have multichannel. `Area::coding` says so, and the frames are given as they are.
  `dst::Decoder` decodes them if they have no segments and no tables of a single entry; the others give `Error::Unsupported`. In 85 frames
  of two files, with 2 and 5 channels, the result is the same as in ffmpeg, and all of a commercial disc, in stereo and in 5.1, is decoded.
- **Sectors.** Of 2048 bytes, or of 2064, depending on the program that made the copy.
- **Texts.** Those of Western Europe are read. The others (Japanese, Chinese, Korean) are given as they come in `Text::bytes`, with the number that the disc gives them.
- **Virtual tracks.** The whole disc is a single stream: `Track::start` and `Track::frames` say where each one is, in 1/75 of a second.

## How it is made

- AC-3 and DTS are written from the public standards; the comments say which clause each thing comes from. What is ported from
  other libraries only comes from the ones with permissive licences. There is no GPL or LGPL code.
- Musepack gives the same samples as libmpcdec: in 14 files, the largest difference is 6·10⁻⁷, the rounding of `f32`.
- Speex matches libspeex from some 95 dB below the audio, in every mode. It does not have what that library uses in calls to
  hide the packets that are lost.
- AMR gives exactly the same samples as opencore-amr (without clearing the lowest bits, as that library does at the end),
  also in the pauses and with damaged frames. It is different where that library is wrong: in wideband, after a lost
  frame it goes silent instead of going on as the standard says (3GPP TS 26.191), and some numbers overflow when they are
  rounded.
- Compared with ffmpeg, only as a separate program, and with a file decoded by Nero. Without the random noise that the
  standard asks for, AC-3 matches ffmpeg from 90 to 140 dB below the audio. `tools/compare.py` does it with your files.
- The core of DTS matches ffmpeg from 100 to 126 dB below the audio in the test files. With the tables of D.10, put there only to
  check it, it is some 135 dB below full scale in real ones.
- Enhanced coupling of E-AC-3, the phase flags of coupling and the bit allocation deltas follow the standard, but I found
  no file that uses them to check them.

```sh
cargo test
```

## Licence

[MPL-2.0](LICENSE): you can use it in programs of any licence, closed ones too; changes to these files are published
under the same licence. What is ported from other libraries keeps theirs, and its notices go with the programs that use it: they
are in [LICENSES](LICENSES/README.md). With `default-features = false` you choose only the formats you want. The licence is about the code: it says nothing about the patents there may be in your country.

Dolby, Dolby Digital and Dolby Digital Plus are trademarks of Dolby Laboratories. DTS and DTS-HD Master Audio are trademarks of
DTS, Inc. Neither of them has anything to do with this project.
