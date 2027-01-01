"""Camera jitter: designs sets of positions, and scores cycles dumped in the game through the real DLSS (README.md here).

jitter_cycles.py design <folder> <name>=<n>/<cells> <name>=<columns>x<rows> ...
    Writes <folder>/jitter_<name>.txt for the add-on's remote command "jitter @<name>": slanted sets of n positions, as many
    in each of cells x cells parts of the pixel, or even grids, as numbers in the game's Halton series.
jitter_cycles.py score <shots folder> <tag> [--models MK] [--output 3840x2160] [--area x,y,w,h]
    Scores the dumps <tag><name> ("jitter ...", then "mv <steps> <tag><name>", with a still camera while DLSS upscales).
    <tag>ref and <tag>ref2 hold an 8x8 grid from before and after the others: their average is the true picture, and the
    parts that changed most between them are left out.
Needs numpy and scipy.
SPDX-License-Identifier: MIT
"""
import argparse
import tempfile
from concurrent.futures import ProcessPoolExecutor
from math import gcd, lcm
from pathlib import Path

import numpy as np

import replay

SERIES = 2047  # TaaJitter::kSeries
FPS = 94.0
MODELS = "ABCDEFGHIJKLM"
# What a picture is made of: waves of up to six per pixel, the finer the weaker.
WAVES = np.array([(x, y) for x in range(7) for y in range(-6, 7) if (x > 0 or y > 0) and x * x + y * y <= 36], float)
FALL = 1 / (WAVES ** 2).sum(1)


def nearest(places):
    """The numbers of the game's series whose points lie closest to these places (0 to 1), and the largest distance."""
    series = np.array([(replay.halton(i, 2), replay.halton(i, 3)) for i in range(1, SERIES + 1)])
    distance = np.linalg.norm(series[None] - np.asarray(places)[:, None], axis=2)
    return [int(i) + 1 for i in distance.argmin(1)], float(distance.min(1).max())


def grid(columns, rows):
    """An even grid: the column changes halves every frame, the row goes on by one."""
    places = []
    for t in range(columns * rows):
        column, row = t % 2 * columns // 2 + t % columns // 2, (t + t // lcm(columns, rows)) % rows
        places.append(((column + 0.5) / columns, (row + 0.5) / rows))
    return places


def lattice(n, step, shift):
    i = np.arange(n)
    return np.stack([(i + 0.5) / n, ((step * i + shift) % n + 0.5) / n], -1)


def balanced(places, cells):
    if len(places) % cells ** 2:
        return True  # it cannot be
    x, y = np.floor(places * cells + 1e-9).astype(int).T
    return (np.bincount(x * cells + y, minlength=cells ** 2) == len(places) // cells ** 2).all()


def uneven(places):
    """How unevenly the whole set covers the pixel."""
    return float(np.abs(np.exp(2j * np.pi * places @ WAVES.T).mean(0)) ** 2 @ FALL)


def ripple(places, memory=8):
    """How much of its cycle the eye sees in a running average that remembers so many frames."""
    n = len(places)
    waves, rate = np.fft.fft(np.exp(2j * np.pi * places @ WAVES.T), axis=0) / n, np.fft.fftfreq(n)
    kept = np.abs(1 / memory / (1 - (1 - 1 / memory) * np.exp(-2j * np.pi * rate))) ** 2
    seen = 1 / (1 + (rate * FPS / 12) ** 2) ** 2
    return float((np.abs(waves[1:]) ** 2 * (kept * seen)[1:, None]).sum(0) @ FALL)


def slanted(n, cells):
    """n places in rows and columns of their own: the evenest such lattice, in the order that ripples least."""
    ranked = [(uneven(lattice(n, step, shift)), step, shift) for step in range(2, n - 1) for shift in range(n)
              if gcd(step, n) == 1 and balanced(lattice(n, step, shift), cells)]
    places = lattice(n, *min(ranked)[1:])
    random, best = np.random.default_rng(1), None
    starts = [np.arange(n) * m % n for m in range(1, n) if gcd(m, n) == 1] + [random.permutation(n) for _ in range(12)]
    for order in starts:
        value = ripple(places[order])
        for _ in range(500):
            i, j = random.integers(0, n, 2)
            swapped = order.copy()
            swapped[[i, j]] = order[[j, i]]
            if i != j and (other := ripple(places[swapped])) < value - 1e-12:
                order, value = swapped, other
        if best is None or value < best[0]:
            best = value, order
    return places[best[1]]


def design(folder, sets):
    for text in sets:
        name, recipe = text.split("=")
        places = grid(*map(int, recipe.split("x"))) if "x" in recipe else slanted(*map(int, recipe.split("/")))
        numbers, off = nearest(places)
        (Path(folder) / f"jitter_{name}.txt").write_text(" ".join(map(str, numbers)) + "\n")
        print(f"{name}: {len(numbers)} positions, at most {off:.3f} pixels off: {', '.join(map(str, numbers))}")


class Part:
    """An area of the picture in steps that are whole pixels in both the render and the output size."""

    def __init__(self, render, output, area):
        shared = np.array([gcd(render[i], output[i]) for i in (0, 1)])
        out, small = np.array(output) // shared, np.array(render) // shared  # one step
        first = -(-np.array(area[:2]) // out)
        many = np.minimum(np.array(area[2:]) // out, shared - first)
        (self.x, self.y), (self.width, self.height) = first * small, many * small  # render pixels
        self.output = tuple(int(v) for v in many * out)
        self.tiles = [(x, y, 96, 96) for y in range(48, self.output[1] - 100, 180) for x in range(48, self.output[0] - 100, 180)]

    def cut(self, frame):
        return frame[self.y:self.y + self.height, self.x:self.x + self.width]


class Cycle:
    """The frames of one dump (steps, h, w), the jitter of each and the exposure."""

    def __init__(self, folder, name, output, area):
        frames, self.jitter = [], []
        for note in sorted(Path(folder).glob(f"{name}_color_??.txt")):
            words = note.read_text().split()
            size = int(words[0]), int(words[1])
            if not frames:
                self.part, self.exposure = Part(size, output, area), float(words[4])
            frames.append(np.array(self.part.cut(np.memmap(note.with_suffix(".bin"), np.uint32, "r").reshape(size[::-1]))))
            self.jitter.append((float(words[-2]), float(words[-1])))
        self.frames = np.stack(frames)

    def truth(self):
        """Every output pixel's average over the cycle, log2 of the exposed brightness."""
        width, height = self.part.output
        total, count = np.zeros(width * height), np.zeros(width * height)
        for frame, (x, y) in zip(self.frames, self.jitter):
            column = ((np.arange(self.part.width) + 0.5 - x) * width / self.part.width).astype(int).clip(0, width - 1)
            row = ((np.arange(self.part.height) + 0.5 - y) * height / self.part.height).astype(int).clip(0, height - 1)
            at = (row[:, None] * width + column[None]).ravel()
            total += np.bincount(at, (replay.unpack(frame) @ np.float32([0.2126, 0.7152, 0.0722])).ravel(), len(total))
            count += np.bincount(at, minlength=len(count))
        return np.log2(np.maximum(total / np.maximum(count, 1) * self.exposure, 1e-4)).astype(np.float32).reshape(height, width)


def score_one(args):
    folder, name, count, truth, tiles = args
    rows = []
    for shown, (x, y, w, h) in zip(replay.load(folder, name, count, tiles), tiles):
        error, fine, contrast = replay.detail(shown, truth[y:y + h, x:x + w])
        rows.append((100 * replay.flicker(shown)[3], 100 * replay.flicker(shown, blur=1.2)[3], 100 * error, 100 * fine, contrast))
    return name, np.array(rows)


def score(shots, tag, models, output, area):
    names = sorted({note.name.split("_color_")[0] for note in Path(shots).glob(f"{tag}*_color_00.txt")})
    cycles = {name[len(tag):]: Cycle(shots, name, output, area) for name in names}
    references = [cycles[name].truth() for name in ("ref", "ref2")]
    truth, part = sum(references) / 2, cycles["ref"].part
    changed = np.array([np.sqrt(np.mean((references[0] - references[1])[y:y + h, x:x + w] ** 2)) for x, y, w, h in part.tiles])
    still = changed <= np.quantile(changed, 0.6)
    print(f"{part.width} x {part.height} render pixels shown at {part.output[0]} x {part.output[1]}; {still.sum()} of {len(still)} tiles, "
          f"which changed by up to {changed[still].max():.3f} stops between the two references")
    runs = {f"run{i}": (name, model) for i, (name, model) in enumerate((n, m) for n in cycles for m in models)}
    with tempfile.TemporaryDirectory() as folder, ProcessPoolExecutor(8) as pool:
        blank = replay.Still([np.zeros(part.output[::-1], np.uint32)], [(0, 0)], cycles["ref"].exposure)
        job = replay.Job(folder, blank, part.tiles)
        saved = job.run({r: cycles[n].jitter for r, (n, m) in runs.items()}, (part.width, part.height), at_once=4,
                        preset={r: MODELS.index(m) + 1 for r, (n, m) in runs.items()},
                        frames={r: cycles[n].frames for r, (n, m) in runs.items()})
        rows = dict(pool.map(score_one, [(folder, r, saved[r], truth, part.tiles) for r in runs]))
    print("model, positions    | flicker, blurred, of the worst tenth | error of the still picture, fine, fine contrast   (1/100 stops)")
    for run in sorted(runs, key=lambda r: (runs[r][1], len(cycles[runs[r][0]].jitter), runs[r][0])):
        (name, model), row = runs[run], rows[run][still]
        mean = row.mean(0)
        print("%s %-10s %6d | %5.2f %5.2f %5.2f | %5.2f %5.2f %.3f" % (
            model, name, len(cycles[name].jitter), mean[0], mean[1], np.quantile(row[:, 1], 0.9), mean[2], mean[3], mean[4]))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    command = commands.add_parser("design")
    command.add_argument("folder")
    command.add_argument("sets", nargs="+")
    command = commands.add_parser("score")
    command.add_argument("shots")
    command.add_argument("tag")
    command.add_argument("--models", default="M")
    command.add_argument("--output", default="3840x2160")
    command.add_argument("--area", help="output pixels; default: 1536 x 1536 in the middle")
    given = parser.parse_args()
    if given.command == "design":
        design(given.folder, given.sets)
    else:
        size = tuple(map(int, given.output.split("x")))
        middle = [max(0, v // 2 - 768) for v in size] + [1536, 1536]
        score(given.shots, given.tag, given.models, size, list(map(int, given.area.split(","))) if given.area else middle)
