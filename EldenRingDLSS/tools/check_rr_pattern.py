"""Localize the native 10-bit HDR composite pattern relative to Ray Reconstruction.

Use 'rrdump NAME' at a still 4K HDR view. Pass one or more shots/NAME prefixes.
Requires NumPy and OpenCV. This checks one known pattern, not general aliasing.
SPDX-License-Identifier: MIT
"""

import argparse
from pathlib import Path

import cv2
import numpy as np


def header(prefix, stage):
    return (prefix.parent / f"{prefix.name}_{stage}.txt").read_text().split()


def load(prefix, stage, active=None):
    width, height, fmt, index = map(int, header(prefix, stage)[:4])
    # Input and output are unsigned R11G11B10 float. Present is R10G10B10A2 UNORM.
    if min(width, height) <= 0 or (fmt, index) != ((24, 1) if stage == "present" else (26, 0)):
        raise ValueError(f"Unsupported {stage} format or frame. Use one 10-bit HDR capture.")
    path = prefix.parent / f"{prefix.name}_{stage}.bin"
    if path.stat().st_size != width * height * 4:
        raise ValueError(f"Bad size for {path.name}")
    tex = np.memmap(path, dtype="<u4", mode="r", shape=(height, width))
    if active is not None:
        w, h = active
        if not (0 < w <= width and 0 < h <= height):
            raise ValueError("Invalid active input extent")
        tex = tex[:h, :w]
    return tex


def channel(tex, i, present):
    if present:
        return ((tex >> (10*i)) & 1023).astype(np.float32)
    # R11 and B10 share binary16's exponent. Align the mantissa, leaving the sign clear.
    bits = 6 if i < 2 else 5
    value = (tex >> (11*i)) & ((1 << (bits + 5)) - 1)
    return (value << (10 - bits)).astype("<u2").view("<f2").astype(np.float32)


def measure(plane, period):
    if not np.isfinite(plane).all():
        raise ValueError("Non-finite image")
    # Flat areas carry less interference from contrast edges. Take the same fraction in each image.
    residual = plane - cv2.GaussianBlur(plane, (9, 9), 1.6)
    edges = cv2.GaussianBlur(abs(residual), (9, 9), 1.7)
    keep = edges <= np.percentile(edges, 32)
    # Screen-space phase of the game's HDR BlendUI pass. A constant pixel-center shift has
    # no effect on the magnitude of the Fourier coefficient.
    y, x = np.ogrid[:plane.shape[0], :plane.shape[1]]
    phase = ((171*x + 231*y) % period)[keep]
    counts = np.bincount(phase, minlength=period)
    if min(counts) < 32:
        raise ValueError("Too few pixels for this test")
    curve = np.bincount(phase, weights=residual[keep], minlength=period) / counts
    fundamental = abs(np.fft.rfft(curve)[1]) * 2 / period
    deviation = float(residual[keep].std())
    return fundamental, fundamental / max(deviation, 1e-12)


def inspect(prefix, verify):
    w, h = map(int, header(prefix, "mv")[5:7])
    ratios = {}
    for stage in ("color", "output", "present"):
        tex = load(prefix, stage, (w, h) if stage == "color" else None)
        result = [measure(channel(tex, i, stage == "present"), period)
                  for i, period in enumerate((107, 97, 67))]
        amplitude, relative = np.asarray(result).T
        ratios[stage] = relative
        # Only the last stage measures in 10-bit output codes. Compare normalized values across stages.
        print(f"{prefix.name} {stage} {tex.shape[1]}x{tex.shape[0]} "
              f"relative={relative.round(5)} amplitude={amplitude.round(8)}")
    if verify:
        # Reference scene only. With a one-code sawtooth the first harmonic is ~1/pi.
        if (max(ratios["color"].max(), ratios["output"].max()) > .02
                or not np.all((.23 < amplitude) & (amplitude < .40))):
            raise ValueError("Does not match the native Summonwater HDR control")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("prefix", type=Path, nargs="+")
    parser.add_argument("--check-control", action="store_true", help="apply the Summonwater HDR reference bounds")
    args = parser.parse_args()
    for item in args.prefix:
        inspect(item, args.check_control)
