# Files for the tests of Musepack

None of them has anything recorded: they are tones and noise made with ffmpeg (`aevalsrc`, `anoisesrc`) and encoded
with mpcenc 1.30.1.

| File | What it has |
|---|---|
| `standard_44100.mpc` | Two tones and noise, in the `standard` quality, with 4 frames in each packet |
| `noise_48000.mpc` | Pink noise, and the same 5 ms later, in the quality 1.5 |

The `.s16` files are their samples as libmpcdec r495 decodes them, rounded to 16 bits.
