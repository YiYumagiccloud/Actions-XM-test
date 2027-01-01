"""Jobs and scores for dlss_replay.exe: a still picture through the real DLSS in any order of jitter positions.

A job holds one picture as point samples (full-size frames of a still view, each with its own jitter) and lists of orders.
The scores say how much the finished picture flickers and how far it is from the true one. The picture can also be faded by a
pattern of holes, as the game does it. Needs numpy and scipy.
SPDX-License-Identifier: MIT
"""
import struct
import subprocess
from pathlib import Path

import numpy as np
from scipy.ndimage import gaussian_filter

ROOT = Path(__file__).resolve().parents[2]
EXE = ROOT / "build/dlss_replay.exe"
DLL = ROOT / "third_party/dlss/bin/rel"
MAGIC = 0x32414C50


def halton(index, base):
    factor, value = 1.0, 0.0
    while index:
        factor /= base
        value += factor * (index % base)
        index //= base
    return value


def game_jitter(index):
    """The game's jitter for a Halton index (its counter + 1), in render pixels."""
    return halton(index, 2) - 0.5, halton(index, 3) - 0.5


def unpack(texels):
    """R11G11B10 float texels as linear RGB."""
    def part(value, mantissa):
        exponent = (value >> mantissa).astype(np.int32)
        fraction = (value & ((1 << mantissa) - 1)).astype(np.float32) / (1 << mantissa)
        return np.where(exponent == 0, fraction * 2.0 ** -14, (1 + fraction) * np.exp2(exponent - 15.0)).astype(np.float32)
    return np.stack([part(texels & 0x7FF, 6), part(texels >> 11 & 0x7FF, 6), part(texels >> 22, 5)], -1)


class Still:
    """A still picture made of point samples: full-size frames (uint32 texels), each with its own sub-pixel offset, as the
    game renders them at 100% with a still camera. Any place in the picture has the value of the nearest sample."""

    CELLS = 64  # places told apart per output pixel and axis

    def __init__(self, frames, offsets, exposure):
        """offsets: where each frame's samples lie, in output pixels from the pixel's centre (minus its jitter)."""
        self.frames, self.exposure = np.stack(frames), exposure
        self.height, self.width = frames[0].shape
        cell = (np.arange(self.CELLS) + 0.5) / self.CELLS
        place = np.stack(np.meshgrid(cell, cell), -1)[:, :, None]
        samples = [(f, dx, dy) for f in range(len(frames)) for dx in (-1, 0, 1) for dy in (-1, 0, 1)]
        at = np.array([(dx + 0.5 + offsets[f][0], dy + 0.5 + offsets[f][1]) for f, dx, dy in samples])
        self.nearest = np.int32(samples)[((place - at) ** 2).sum(-1).argmin(-1)]  # (cell y, cell x) -> frame, dx, dy
        self.light = None

    def truth(self, moved=(0, 0)):
        """Every output pixel's average (log2 brightness) after the picture moved by so many output pixels."""
        if self.light is None:
            self.light = np.stack([unpack(frame) @ np.float32([0.2126, 0.7152, 0.0722]) for frame in self.frames])
        n = self.CELLS
        cells = np.arange(n) - np.round(np.array(moved)[:, None] * n).astype(int)  # x, then y
        (x, y), (px, py) = cells % n, cells // n
        pick = self.nearest[y[:, None], x[None]].copy()
        pick[..., 1] += px[None]
        pick[..., 2] += py[:, None]
        picks, share = np.unique(pick.reshape(-1, 3), axis=0, return_counts=True)
        total = sum(np.roll(self.light[f], (-dy, -dx), (0, 1)) * np.float32(k) for (f, dx, dy), k in zip(picks, share))
        return np.log2(np.maximum(total / np.float32(n * n) * self.exposure, 1e-4))

    @staticmethod
    def faded(truth, strength, behind):
        """A true picture of which only this share is there, and the rest shows the part `behind` (x, y) pixels away."""
        return np.log2(strength * np.exp2(truth) + (1 - strength) * np.exp2(np.roll(truth, (-behind[1], -behind[0]), (0, 1))))


class Job:
    """One picture and the areas of it to look at, for any number of orders."""

    def __init__(self, folder, still, areas, behind=(0, 0)):
        """areas: (x, y, w, h) in output pixels. behind: how far away (x, y) the part is that shows through the holes."""
        self.folder, self.still, self.areas = Path(folder), still, areas
        self.folder.mkdir(parents=True, exist_ok=True)
        with open(self.folder / "picture.bin", "wb") as out:
            out.write(struct.pack("<6If2i", MAGIC, len(still.frames), still.width, still.height, still.CELLS, len(areas),
                                  still.exposure, *behind))
            for part in (np.uint32(areas), still.nearest, still.frames):
                out.write(np.ascontiguousarray(part).tobytes())

    def run(self, orders, size, preset=13, first=256, shortest=128, pan=(0, 0), fade=None, frames=None, at_once=3):
        """orders: {name: jitter offsets, one per step}. Returns {name: number of saved frames}, whole cycles, so that an
        order's beat falls on one line of the spectrum. size: the render size; preset, size, pan, fade and frames may be
        {name: value}.
        pan: how far the picture moves per frame (output pixels); then `first` and `shortest` are exact, and the picture is
        in its own place in the middle of the saved frames.
        fade: (how much is there, 8x8 thresholds from 0 to 255 per frame).
        frames: the game's own frames to take instead of the picture, one per step (uint32 texels, steps x height x width),
        or a pair of them and as many of depth (float32)."""
        def of(value, name):
            return value[name] if isinstance(value, dict) else value
        lines, saved, patterns = [], {}, {}
        for name, steps in orders.items():
            moving, cycle = any(of(pan, name)), len(steps)
            strength, holes, own = 1, "-", "-"
            if of(fade, name) is not None:
                strength, pattern = of(fade, name)
                content = np.uint8(pattern).tobytes()
                holes = patterns.setdefault(content, f"holes{len(patterns)}.bin")
                (self.folder / holes).write_bytes(content)
            if of(frames, name) is not None:
                given = of(frames, name)
                parts = given if isinstance(given, tuple) else (given,)
                own = f"frames_{name}.bin"
                (self.folder / own).write_bytes(b"".join(np.ascontiguousarray(part).tobytes() for part in parts))
            saved[name] = shortest if moving else cycle * -(-shortest // cycle)
            numbers = [of(preset, name), *of(size, name), first if moving else max(first, 2 * cycle), saved[name], *of(pan, name),
                       strength]
            lines.append(" ".join([name, *map(str, numbers), holes, own, *(f"{v:.6f}" for step in steps for v in step)]))
        runs = []
        for i in range(min(at_once, len(lines))):  # the CPU side takes longer than DLSS: several at once
            path = self.folder / f"orders{i}.txt"
            path.write_text("\n".join(lines[i::at_once]) + "\n")
            runs.append(subprocess.Popen([str(EXE), str(DLL), str(self.folder), str(path)], stdout=subprocess.PIPE,
                                         stderr=subprocess.STDOUT, text=True))
        output = [run.communicate()[0] for run in runs]
        if any(run.returncode for run in runs):
            raise RuntimeError("".join(output))
        return saved


def load(folder, name, count, areas):
    """What DLSS showed, per area (frames, h, w), in log2 brightness."""
    values = np.fromfile(Path(folder) / f"{name}.bin", np.float32).reshape(count, -1)
    out, at = [], 0
    for _, _, w, h in areas:
        out.append(values[:, at:at + w * h].reshape(count, h, w))
        at += w * h
    return out


def flicker(shown, fps=94.0, blur=0.0):
    """Changes over time in one area, in stops (rms): slow (up to 8 Hz), middle (to 16 Hz), fast, and one figure weighted
    by how well the eye sees each rate."""
    if blur:
        shown = gaussian_filter(shown, (0, blur, blur))
    spectrum = np.fft.rfft(shown - shown.mean(0), axis=0) / len(shown)
    power = 2 * (np.abs(spectrum) ** 2).mean((1, 2))
    hertz = np.fft.rfftfreq(len(shown), 1 / fps)
    seen = 1 / (1 + (hertz / 12) ** 2)

    def band(low, high):
        return float(np.sqrt(power[(hertz > low) & (hertz <= high)].sum()))
    return band(0, 8), band(8, 16), band(16, 1e9), float(np.sqrt((power * seen ** 2)[1:].sum()))


def detail(shown, truth):
    """The average picture against the true one: error (rms, stops) in all and in the finest detail, and its contrast there."""
    mean = shown.mean(0)
    fine, fine_truth = mean - gaussian_filter(mean, 1.5), truth - gaussian_filter(truth, 1.5)
    return (float(np.sqrt(np.mean((mean - truth - np.mean(mean - truth)) ** 2))),
            float(np.sqrt(np.mean((fine - fine_truth) ** 2))), float(fine.std() / fine_truth.std()))
