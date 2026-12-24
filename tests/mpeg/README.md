# Files for the tests of MPEG audio

None of them has anything recorded: they are a tone and noise made with ffmpeg (`aevalsrc`). `vbr_22050.mp3` has a variable
bit rate and does not say how long it is (`libmp3lame -q:a 5 -write_xing 0`), `info_44100.mp3` does, and has tags at both
ends, and `layer2_48000.mp2` is of the layer II.
