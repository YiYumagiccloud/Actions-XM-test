"""Test ER motion-vector sign and magnitude in a continuous camera pan.

    python check_rr_motion.py path/to/shots/pan 2572 1448

Record a burst with "mv 10 pan" while moving horizontally. Supply the **render**
dimensions printed by "rr". Requires NumPy and OpenCV. Avoid menus, large
exposure changes, particle bursts and cuts. This is a scene-dependent check,
so review scores instead of expecting a universal error threshold.

SPDX-License-Identifier: MIT
"""
import argparse
from pathlib import Path

import cv2
import numpy as np

SCALES = (-1, 0, 0.5, 0.9, 1, 1.1, 1.5, 2)


def surface(path, expected_format, index, w, h):
    width, height, fmt, seq = map(int, path.with_suffix(".txt").read_text().split()[:4])
    if fmt != expected_format or index != seq or not (0 < w <= width and 0 < h <= height):
        raise ValueError(f"Unexpected surface or non-consecutive capture at {path}")
    shape = (height, width, 2) if fmt == 34 else (height, width)
    return np.memmap(path, "<f2" if fmt == 34 else "<u4", "r", shape=shape)[:h, :w]


def check(prefix, w, h):
    x, y = np.meshgrid(np.arange(10, w - 10, 3, dtype="f"), np.arange(10, h - 10, 3, dtype="f"))
    sy, sx = y.astype(int), x.astype(int)
    previous = None
    table = []
    magnitudes = []
    for index, path in enumerate(sorted(prefix.parent.glob(prefix.name + "_mv_??.bin"))):
        motion = surface(path, 34, index, w, h)[sy, sx].astype("f")
        color = surface(path.with_name(f"{prefix.name}_color_{index:02}.bin"), 26, index, w, h)
        # Use G11 as a brightness proxy. Pad the mantissa for conversion to float16.
        green = (((color >> 11) & 2047) << 4).astype("<u2").view("<f2")
        image = cv2.GaussianBlur(np.log2(0.001 + green.astype("f")), (5, 5), 0.95)
        if not (np.isfinite(image).all() and np.isfinite(motion).all()):
            raise ValueError(f"Non-finite values at {path}")
        if previous is not None:
            dx, dy = -h * motion[..., 0], -h * motion[..., 1]
            mag = np.hypot(dx, dy)
            magnitudes.append(np.percentile(mag, [50, 95, 99]))
            # Compare identical interior pixels for all sign and scale hypotheses.
            use = ((mag > 2) & (x - 2 * abs(dx) > 0) & (x + 2 * abs(dx) < w - 1)
                   & (y - 2 * abs(dy) > 0) & (y + 2 * abs(dy) < h - 1))
            if use.sum() > 1000:
                # Keep both dimensions below OpenCV remap's 32767 limit.
                stride = max(32, (int(use.sum()) + 31999) // 32000)
                u, v, mx, my = (a[use][::stride, None] for a in (x, y, dx, dy))
                current = image[sy[use], sx[use]][::stride]
                scores = []
                for scale in SCALES:
                    prediction = cv2.remap(previous, u + scale * mx, v + scale * my, cv2.INTER_LINEAR)
                    scores.append(np.median(np.abs(prediction.ravel() - current)))
                table.append(scores)
        previous = image
    if len(table) < 3:
        raise ValueError("Need at least three usable pairs in a pan with motion over two render pixels")
    print(prefix.name, "median/p95/p99 travel in pixels", np.round(np.median(magnitudes, axis=0), 4))
    errors = np.median(table, axis=0)
    print("Median absolute error in log2 green across", len(table), "pairs")
    for scale, error in zip(SCALES, errors):
        print(f"  {scale:4g} x submitted motion   {error:.5f}")
    return bool(errors[SCALES.index(1)] < np.delete(errors, SCALES.index(1)).min())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("prefix", type=Path)
    parser.add_argument("width", type=int)
    parser.add_argument("height", type=int)
    args = parser.parse_args()
    raise SystemExit(0 if check(args.prefix, args.width, args.height) else 1)
