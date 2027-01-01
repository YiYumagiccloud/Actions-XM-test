"""Finds brief dark or bright frames in flash_watch recordings: analyze.py [--threshold 0.04] <file.bin> ...

A frame is flagged when its mean brightness, or that of one of 6x4 screen tiles, differs from the median of its
neighbours (4 each side) and both sides agree with each other, so camera movement and real light changes don't count.
Tiles use three times the threshold. "missed" is the share of displayed frames the recorder did not see.
"""
import argparse
import struct
from pathlib import Path

import numpy as np

COLUMNS, ROWS, REACH = 6, 4, 4


def load(path):
    data = Path(path).read_bytes()
    if data[:4] != b"FLSH":
        raise SystemExit(f"{path}: not a flash_watch file")
    w, h, n = struct.unpack_from("<3I", data, 4)
    record = np.dtype([("time", "<f8"), ("shown", "<u4"), ("pad", "<u4"), ("pixels", "u1", (h, w, 4))])
    return np.frombuffer(data, record, n, 16)


def pulses(series, threshold):
    """Signed relative size of one- to three-frame pulses per frame (0 where there is none). series: frames x signals."""
    n = len(series)
    size = np.zeros_like(series)
    for i in range(REACH, n - REACH):
        before, after = np.median(series[i - REACH:i], 0), np.median(series[i + 1:i + 1 + REACH], 0)
        base = np.maximum((before + after) / 2, 1)
        change = series[i] / base - 1
        settled = np.abs(before - after) / base < np.abs(change) / 3
        size[i] = np.where(settled & (np.abs(change) > threshold), change, 0)
    return size


def analyse(frames, threshold=0.04):
    grey = frames["pixels"][..., :3].astype(np.float32) @ np.float32([0.0722, 0.7152, 0.2126])
    n, h, w = grey.shape
    th, tw = h // ROWS, w // COLUMNS
    tiles = grey[:, :th * ROWS, :tw * COLUMNS].reshape(n, ROWS, th, COLUMNS, tw).mean((2, 4)).reshape(n, -1)
    full = pulses(grey.mean((1, 2))[:, None], threshold)[:, 0]
    # Very dark tiles flicker by large ratios on noise alone.
    tile = np.where(tiles.mean(0) > 6, pulses(tiles, 3 * threshold), 0)
    return grey, full, tile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", nargs="+")
    parser.add_argument("--threshold", type=float, default=0.04)
    args = parser.parse_args()
    for path in args.files:
        frames = load(path)
        if len(frames) < 3 * REACH:
            print(f"{Path(path).stem}: only {len(frames)} frames")
            continue
        grey, full, tile = analyse(frames, args.threshold)
        t = frames["time"]
        shown = int(frames["shown"][1:].sum())
        gaps = np.diff(t) * 1000
        dark, bright = np.flatnonzero(full < 0), np.flatnonzero(full > 0)
        tile_dark = np.flatnonzero((tile < 0).any(1))
        print(f"{Path(path).stem}: {len(frames)} frames, {(len(frames) - 1) / (t[-1] - t[0]):.0f}/s, missed "
              f"{100 * (1 - (len(frames) - 1) / max(shown, 1)):.1f}%, longest gap {gaps.max():.0f} ms, mean "
              f"{grey.mean():.0f} | whole-screen dark {len(dark)}, bright {len(bright)}; dark tiles in {len(tile_dark)} frames")
        for i in dark[:6]:
            print(f"   {t[i]:.3f} s frame {i}: {100 * full[i]:+.0f}%")


if __name__ == "__main__":
    main()
