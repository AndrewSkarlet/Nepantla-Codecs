# Files for the tests of Matroska

None of them has anything recorded. `index.mka` and `pipe.mka` are 12 seconds of quiet noise in FLAC, put in Matroska by ffmpeg:
the second one through a pipe, so it has no index, nor its length, nor the sizes of its clusters. `aac_mkvmerge.mka` and
`opus_mkvmerge.webm` are a second of two tones, put in Matroska by mkvmerge 82.0, which puts several frames in each block.

`tags.mka` and `cover_track.mka` are 0.2 seconds of a tone with tags and a red square as the cover, made with ffmpeg: in the
first one it is attached (`-attach c.jpg -metadata:s:t mimetype=image/jpeg`), and in the second one it is copied as a track of
video (`-map 0 -map 1 -c:a flac -c:v copy`).
