# Files for the tests of AMR

None of them has anything recorded: they are tones that move, with some noise and with pauses, made with ffmpeg
(`aevalsrc`). `narrow.amr` was encoded with opencore-amr and `wide.awb` with vo-amrwbenc, with a new rate every seven
frames and with DTX, which sends almost nothing in the pauses.

The ones that end in `_damaged` are the same, but some frames never came (their type is 14 or 15) and others have wrong
bits and say so.

The tests have the sum of the samples that opencore-amr 0.1.6 gives. For `wide_damaged.awb` it is the sum with these
mistakes of that library corrected, because this one does not have them:

- After a lost frame, it should go on with the gains of the last five subframes, but it does not move them as they come,
  so it goes on with silence. The energies of the last four are not moved either, and their mean is divided by 8. It is
  done as 3GPP TS 26.191 says (6.2.3).
- Some numbers go around instead of stopping at their limit when they are rounded, and some shifts of 16 or more bits do
  not shift that much.

`narrow.3gp` and `wide.3gp` are the first 2 seconds of `narrow.amr` and `wide.awb` in a 3GP, made with ffmpeg
(`-t 2 -c copy`).
