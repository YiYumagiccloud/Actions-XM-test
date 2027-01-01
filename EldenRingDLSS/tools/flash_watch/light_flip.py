"""Finds lighting that differs when the camera returns to the same view: light_flip.py [--sheet out.png] <file.bin> ...

Record with flash_watch while the camera pans slowly to one side and back, several times. Each frame is matched with
the most similar view of the other passes, by its edges and not its brightness, and the light on 12x7 screen tiles is
compared. A flip is a run of frames in which many tiles differ from the same view in another pass. Smooth changes (time
of day, clouds) show up too, but as small differences that grow with the time between the passes.

Light that changes at the same angle in every pass looks the same each time, so sudden changes are listed as well:
views 0.15 s apart are lined up and their tiles compared. A change counts when it stays for the next views.
"""
import argparse
from pathlib import Path

import numpy as np

from analyze import load

COLUMNS, ROWS = 12, 7
LEVEL = 0.10  # log brightness (stored pixel value) a tile has to differ by
SHARE = 0.25  # share of the tiles that have to
MATCH = 0.55  # lowest edge correlation that still counts as the same view
APART = 1.0  # seconds: nearer frames are the same pass


def blur(image, reach):
    """Box mean over (2 * reach + 1) pixels each way, edges repeated. image: frames x rows x columns."""
    size = 2 * reach + 1
    for axis in (1, 2):
        pad = [(0, 0)] * 3
        pad[axis] = (reach + 1, reach)
        total = np.cumsum(np.pad(image, pad, mode="edge"), axis=axis, dtype=np.float64)
        n = total.shape[axis]
        image = (np.take(total, range(size, n), axis) - np.take(total, range(n - size), axis)) / size
    return image.astype(np.float32)


def describe(frames):
    grey = frames["pixels"][..., :3].astype(np.float32) @ np.float32([0.0722, 0.7152, 0.2126])
    log = np.log(grey + 8)
    detail = log - blur(log, 3)
    detail /= np.sqrt(blur(detail**2, 5)) + 0.02  # equal contrast everywhere: a change of light keeps the edges
    detail = detail.reshape(len(grey), -1)
    detail -= detail.mean(1, keepdims=True)
    detail /= np.linalg.norm(detail, axis=1, keepdims=True) + 1e-6
    n, h, w = log.shape
    th, tw = h // ROWS, w // COLUMNS
    tiles = log[:, :th * ROWS, :tw * COLUMNS].reshape(n, ROWS, th, COLUMNS, tw).mean((2, 4)).reshape(n, -1)
    return log, detail, tiles


def compare(time, detail, tiles):
    """For each frame: share of tiles lit differently in the matching view of another pass, that frame, and the match."""
    n = len(time)
    share, partner, match = np.zeros(n), np.full(n, -1), np.zeros(n)
    like = detail @ detail.T
    for i in range(n):
        far = np.abs(time - time[i]) > APART
        candidates = np.flatnonzero(far & (like[i] >= MATCH))
        if not len(candidates):
            continue
        # The best match of each other pass (runs of candidate frames), then the one whose light differs most.
        runs = np.split(candidates, np.flatnonzero(np.diff(time[candidates]) > APART / 2) + 1)
        best = [r[np.argmax(like[i, r])] for r in runs]
        off = [(np.abs(tiles[i] - tiles[j]) > LEVEL).mean() for j in best]
        k = int(np.argmax(off))
        share[i], partner[i], match[i] = off[k], best[k], like[i, best[k]]
    return share, partner, match


def shifted(image, dx, dy):
    """The part of `image` that overlaps the next view when the picture moved by (dx, dy) pixels."""
    h, w = image.shape
    return image[max(dy, 0):h + min(dy, 0), max(dx, 0):w + min(dx, 0)]


def sudden(log, gap=3, reach=8):
    """For each frame: share of tiles whose light changed between it and the view `gap` frames later, lined up."""
    n, h, w = log.shape
    edges = log - blur(log, 3)
    share = np.zeros(n)
    for i in range(n - gap):
        best, at = -2.0, (0, 0)
        for dy in (-2, -1, 0, 1, 2):
            for dx in range(-reach, reach + 1):
                a, b = shifted(edges[i], dx, dy).ravel(), shifted(edges[i + gap], -dx, -dy).ravel()
                like = a @ b / (np.sqrt((a @ a) * (b @ b)) + 1e-6)
                if like > best:
                    best, at = like, (dx, dy)
        if best < 0.4:  # something close passed the camera, or it turned too fast
            continue
        a, b = shifted(log[i], *at), shifted(log[i + gap], -at[0], -at[1])
        th, tw = a.shape[0] // ROWS, a.shape[1] // COLUMNS
        cut = (b - a)[:th * ROWS, :tw * COLUMNS].reshape(ROWS, th, COLUMNS, tw).mean((1, 3))
        share[i] = (np.abs(cut) > LEVEL).mean()
    return share


def runs_of(flags, least=4):
    edges = np.flatnonzero(np.diff(np.r_[0, flags.astype(int), 0]))
    return [(a, b) for a, b in zip(edges[::2], edges[1::2]) if b - a >= least]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", nargs="+")
    parser.add_argument("--rate", type=float, default=20, help="frames per second to compare")
    parser.add_argument("--sheet", help="save the clearest pair of views side by side (needs Pillow)")
    args = parser.parse_args()
    clearest = (0, None)
    for path in args.files:
        frames = load(path)
        time = frames["time"]
        keep = np.unique(np.searchsorted(time, np.arange(time[0], time[-1], 1 / args.rate)))
        frames, time = frames[keep], time[keep] - time[0]
        log, detail, tiles = describe(frames)
        share, partner, match = compare(time, detail, tiles)
        jumps = runs_of(sudden(log) > SHARE, least=2)
        seen = partner >= 0
        flips = runs_of(share > SHARE)
        print(f"{Path(path).stem}: {len(time)} views, {100 * seen.mean():.0f}% seen again (edge match "
              f"{np.median(match[seen]) if seen.any() else 0:.2f}), tiles lit differently: median "
              f"{100 * np.median(share[seen]) if seen.any() else 0:.0f}%, most {100 * share.max():.0f}% | "
              f"{len(flips)} runs of flipped light, {len(jumps)} sudden changes")
        if jumps:
            print("   sudden changes at " + ", ".join(f"{time[a]:.2f}" for a, _ in jumps[:12]) + " s")
        for a, b in flips[:8]:
            i = a + int(np.argmax(share[a:b]))
            print(f"   {time[a]:.2f}-{time[b - 1]:.2f} s: {100 * share[i]:.0f}% of the tiles differ from {time[partner[i]]:.2f} s")
            if share[i] > clearest[0]:
                clearest = (share[i], np.hstack([frames["pixels"][k][..., 2::-1] for k in (i, partner[i])]))
        if seen.mean() < 0.5:
            print("   most views were not seen twice: the camera did not come back, so this says little")
    if args.sheet and clearest[1] is not None:
        from PIL import Image

        image = Image.fromarray(clearest[1])
        image.resize((image.width * 6, image.height * 6)).save(args.sheet)


if __name__ == "__main__":
    main()
