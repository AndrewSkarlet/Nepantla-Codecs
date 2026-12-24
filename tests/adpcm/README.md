# Files for the tests of ADPCM

None of them has anything recorded: they are tones that move and noise, made with ffmpeg (`aevalsrc`) and encoded with its
`adpcm_ima_wav` and `adpcm_ms` encoders, with blocks of 256 bytes.

The `.s16` files are their samples. The ones of Microsoft are as ffmpeg decodes them. The ones of the IMA are as the
`audioop` module of Python 3.11 does it, because ffmpeg rounds in a different way from the one that the IMA recommends.
