Tones and noise made with ffmpeg 6.1.1 and flac 1.4.3 for this library. There is no recording of anyone.

- `mid_side_32.flac`, `left_side_32.flac`, `right_side_32.flac`: 0.1 s of loud noise in one channel and a tone in the other, of 32 bits, with the
  channels joined in each of the three ways. The difference of the two needs 33 bits.

  ```sh
  ffmpeg -f lavfi -i "anoisesrc=r=44100:d=0.1:a=0.98:seed=3" -f lavfi -i "sine=f=300:r=44100:d=0.1" -filter_complex "[0][1]amerge=inputs=2" \
    -c:a flac -sample_fmt s32 -strict experimental -bits_per_raw_sample 32 -ch_mode mid_side mid_side_32.flac
  ```

- `reference_32.flac`: 0.12 s of a loud tone with very soft noise, almost the same in the two channels, of 32 bits, from the reference encoder
  (`flac -8 --until=0:00.12`).
- `small_24.flac`: 0.15 s of two tones of 24 bits, with ffmpeg.
