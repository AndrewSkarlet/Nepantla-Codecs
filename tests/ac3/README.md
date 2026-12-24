# Files for the tests of AC-3 and E-AC-3

None of them has anything recorded: they are tones and noise made with ffmpeg (`aevalsrc`, `anoisesrc`), encoded
with its `ac3` and `eac3` encoders, and cut to a few frames.

| File | What it has |
|---|---|
| `51_448.ac3` | 5.1 at 48 kHz: tones of 300, 500, 700, 50 (LFE) and 1100 Hz, and noise |
| `stereo_192.ac3` | Pink noise and a tone of 440 Hz, at 48 kHz |
| `stereo_44100.ac3`, `stereo_32000.ac3` | White noise |
| `mono_96.ac3` | Pink noise, at 48 kHz |
| `51_384.eac3` | The signal of `51_448.ac3` |

In the AC-3 ones, the flags that ask for noise in the place of the mantissas with no bits (`dithflag`) are off, and
the check sum is made again: every decoder has to give the same samples. The `.s16` files are those samples, as ffmpeg
6.1.1 decodes them, in 16 bits and in the order of the WAV channels.
