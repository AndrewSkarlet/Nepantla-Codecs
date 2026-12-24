# Files for the tests of Speex

None of them has anything recorded: they are tones that move, with some noise, made with ffmpeg (`aevalsrc`) and
encoded with its `libspeex` encoder. The number is the quality (`-cbr_quality`): between all of them there are all the
modes of each band. `stereo_6.spx` has the same tones in both channels, with the right one lower, and two frames in
each packet.

The `.s16` files are their samples as libspeex 1.2.1 decodes them (its floating point version), rounded to 16 bits and
without the ones that the encoder and the decoder add at the start.
