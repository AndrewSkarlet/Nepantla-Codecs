# Files for the tests of DTS

None of them has anything recorded: they are tones and noise made with ffmpeg (`aevalsrc`, `anoisesrc`, `sine`),
encoded with its `dca` encoder, and cut to a few frames.

| File | What it has |
|---|---|
| `51_754.dts` | 5.1 at 48 kHz: tones of 300, 500, 700, 50 (LFE) and 1100 Hz, and noise |
| `stereo_44100.dts` | Pink noise, and the same 5 ms later |
| `mono_256.dts` | Pink noise, at 48 kHz |
| `prediction.dts` | A tone of 1 kHz, with prediction (`-dca_adpcm 1`), which needs the first table of D.10 |

The `.s16` files are their samples as ffmpeg 6.1.1 decodes them, in 16 bits and in the order of the WAV channels.
