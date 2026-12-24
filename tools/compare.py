#!/usr/bin/env python3
"""Compares the decoders with ffmpeg, which it runs as another program.

    cargo build --release --example decode
    python3 tools/compare.py FILE.ac3 [FILE.eac3 ...]

For each channel it gives how far below the audio the difference is, in dB. With most files it cannot go over 30 or
50 dB in AC-3, and it is not an error: the standard asks for random noise where there are no bits, and each decoder has its
own. It needs numpy.
"""

import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np

DECODER = Path(__file__).parent.parent / "target/release/examples/decode"


def wav(path):
    data = path.read_bytes()
    channels = int.from_bytes(data[22:24], "little")
    return np.frombuffer(data[data.index(b"data", 36) + 8 :], "<f4").reshape(-1, channels).astype(float)


for name in sys.argv[1:]:
    with tempfile.TemporaryDirectory() as folder:
        ours, theirs = Path(folder, "ours.wav"), Path(folder, "theirs.wav")
        done = subprocess.run([DECODER, name, ours], capture_output=True, text=True)
        if done.returncode:
            print(f"{name}: {done.stderr.strip()}")
            continue
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", name, "-c:a", "pcm_f32le", theirs])
        a, b = wav(ours), wav(theirs)
    if a.shape[1] != b.shape[1]:
        print(f"{name}: {a.shape[1]} channels, and ffmpeg gives {b.shape[1]}")
        continue
    frames = min(len(a), len(b))
    error, power = ((a[:frames] - b[:frames]) ** 2).mean(0), (b[:frames] ** 2).mean(0)
    levels = " ".join("same" if e == 0 else f"{10 * np.log10(max(p, 1e-20) / e):.1f}" for e, p in zip(error, power))
    print(f"{name}: {done.stdout.strip()} | {len(a)} and {len(b)} frames | {levels} dB")
