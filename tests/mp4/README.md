# Files for the tests of MP4

Tones of 440 Hz made with ffmpeg (`sine`): `edits.m4a` is AAC, `fragments.m4a` is the same one in fragments
(`-c copy -movflags frag_keyframe+delay_moov -frag_duration 200000`), and `none.m4a` is ALAC.
