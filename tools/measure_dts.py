#!/usr/bin/env python3
"""Measures the two tables of DTS that its standard describes but does not print (ETSI TS 102 114, D.10).

    python3 tools/measure_dts.py              # measures them, and compares them with the ones of the library
    python3 tools/measure_dts.py -o FILE      # and writes them

It writes DTS files with every entry of both tables, as the standard says that they are written, gives them to ffmpeg, which
it runs as another program, and works out the numbers from the samples that come back. Nothing here comes from the code of
ffmpeg or of any other decoder.

A sub-band that sounds alone always sounds the same, so what one known sample gives is enough to go back from the output to
the samples of the sub-bands. Each entry is measured in three sub-bands, in a different order in each one, and the numbers of
the tables are whole, so an error would be seen: they have to come out close to a whole number, and the same three times.

It needs numpy and ffmpeg (6.1.1 was used), and takes a few seconds.
"""

import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np

TABLES = Path(__file__).parent.parent / "src/dts/vectors.bin"

FRAME_BYTES = 1024
SUBFRAME = 1024  # Samples of the output for each 32 of a sub-band
QUANTIZER, LEVEL_BITS = 20, 17
STEP = 1258  # Its step size, in 2^-22 (table D.2.1)
SCALE = 60  # Index of the scale factor of everything that sounds, in the table of 7 bits (D.1.2)
WINDOW = 2 * SUBFRAME


class Bits:
    def __init__(self):
        self.parts = []

    def put(self, value, count):
        self.parts.append(format(value & ((1 << count) - 1), f"0{count}b"))

    def bytes(self, size):
        bits = "".join(self.parts)
        assert len(bits) <= 8 * size
        return int(bits.ljust(8 * size, "0"), 2).to_bytes(size, "big")


def frame(first, vectors_from):
    """A frame of one channel at 48 kHz with two subframes, the second one silent. `first` has what sounds in the other: for
    each sub-band, the levels of its samples and its entry of D.10.1 (or None), or its entry of D.10.2"""
    b = Bits()
    # Table 5-1: a normal frame of 64 blocks, with the filter of perfect reconstruction, and version 7
    for value, count in [(0x7FFE8001, 32), (1, 1), (31, 5), (0, 1), (63, 7), (FRAME_BYTES - 1, 14), (0, 6), (13, 4), (15, 5)]:
        b.put(value, count)
    b.put(0, 1 + 1 + 1 + 1 + 1 + 3 + 1 + 1 + 2)
    for value, count in [(1, 1), (1, 1), (7, 4), (0, 2), (6, 3), (0, 2), (0, 4)]:
        b.put(value, count)
    # Table 5-21: 32 sub-bands, and the scale factors in 7 bits
    for value, count in [(1, 4), (0, 3), (30, 5), (vectors_from - 1, 5), (0, 3), (0, 2), (6, 3), (6, 3)]:
        b.put(value, count)
    for count in [1, 2, 2, 2, 2, 3, 3, 3, 3, 3]:
        b.put(-1, count)
    for bands in [first, {}]:
        # Table 5-28
        b.put(3, 2)
        b.put(0, 3)
        predicted = {band: entry for band, (_, entry) in bands.items() if band < vectors_from and entry is not None}
        for band in range(32):
            b.put(band in predicted, 1)
        for band in sorted(predicted):
            b.put(predicted[band], 12)
        for band in range(vectors_from):
            b.put(QUANTIZER if band in bands else 0, 5)
        for band in range(vectors_from):
            if band in bands:
                b.put(0, 1)
        for band in range(32):
            if band in bands or band >= vectors_from:
                b.put(SCALE if band in bands else 0, 7)
        # Table 5-29
        for band in range(vectors_from, 32):
            b.put(bands[band][1] if band in bands else 0, 10)
        for part in range(0, 32, 8):
            for band in range(vectors_from):
                if band in bands:
                    for level in bands[band][0][part : part + 8]:
                        b.put(level, LEVEL_BITS)
        b.put(0xFFFF, 16)
    return b.bytes(FRAME_BYTES)


def play(frames):
    """What ffmpeg makes of each frame, with the end of the filter in the silence after it"""
    silence = frame({}, 1)
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder, "vectors.dts")
        path.write_bytes(b"".join([silence, *frames, silence]))
        command = ["ffmpeg", "-v", "error", "-f", "dts", "-i", path, "-f", "f32le", "-c:a", "pcm_f32le", "-"]
        out = np.frombuffer(subprocess.run(command, capture_output=True, check=True).stdout, "<f4").astype(float)
    assert len(out) == (len(frames) + 2) * WINDOW, "ffmpeg did not take all the frames"
    return out[WINDOW:-WINDOW].reshape(len(frames), WINDOW)


def analysis(bands):
    """What goes from the output to the samples of each sub-band, in levels"""
    columns = []
    for band in bands:
        one = play([frame({band: ([1 << 15] + [0] * 31, None)}, band + 1)])[0] / (1 << 15)
        columns += [np.concatenate([np.zeros(32 * n), one])[:WINDOW] for n in range(32)]
    return np.linalg.pinv(np.array(columns).T)


def measure(count, bands, make, solve):
    """Every entry of a table, in all the `bands`"""

    def entry(i, j):
        return (i * (2 * j + 1) + 37 * j) % count

    back = analysis(bands)
    out = play([make({band: entry(i, j) for j, band in enumerate(bands)}) for i in range(count)])
    samples = (back @ out.T).T.reshape(count, len(bands), 32)
    found = [[None] * count for _ in bands]
    for i in range(count):
        for j in range(len(bands)):
            found[j][entry(i, j)] = solve(samples[i, j])
    found = np.array(found)
    whole = np.rint(found).astype(int)
    print(f"{count} entries: at most {np.abs(found - whole).max():.3f} from a whole number")
    assert (np.abs(found - whole) < 0.25).all() and (whole == whole[0]).all(), "they are not the same in all the sub-bands"
    return whole[0]


def prediction():
    """D.10.1: four coefficients, in 2^-13. The samples are a known noise plus what is predicted from the last four"""
    random = np.random.default_rng(1)
    noise = random.choice([-1, 1], 32) * random.integers(1 << 14, 1 << 16, 32)

    def make(entries):
        return frame({band: ([int(x) for x in noise], entry) for band, entry in entries.items()}, 20)

    def solve(x):
        before = np.concatenate([np.zeros(4), x])
        last = np.array([before[n : n + 4][::-1] for n in range(32)])
        return np.linalg.lstsq(last, x - noise, rcond=None)[0] * (1 << 13)

    return measure(4096, [4, 11, 19], make, solve)


def high_bands():
    """D.10.2: 32 samples, in 2^-4"""

    def make(entries):
        return frame({band: (None, entry) for band, entry in entries.items()}, 1)

    return measure(1024, [5, 14, 25], make, lambda x: x * STEP / (1 << 22) * 16)


if __name__ == "__main__":
    first, second = prediction(), high_bands()
    assert first[0, 0] == 9928, "the only number that the standard prints"
    data = first.astype("<i2").tobytes() + second.astype("i1").tobytes()
    if sys.argv[1:2] == ["-o"]:
        Path(sys.argv[2]).write_bytes(data)
    elif TABLES.read_bytes() == data:
        print("the same as the ones of the library")
    else:
        sys.exit("they are not the ones of the library")
