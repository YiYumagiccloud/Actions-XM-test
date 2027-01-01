"""Reads a "lightwatch" recording or a player's problem report: light_watch.py <file.bin|report.zip> [--at <seconds> ...] [--clock]

Lists the lighting passes, then each short dropout: a pass that is drawn fewer (or more) times for 1 to 120 frames and
then as often as before, and constants that were overwritten between recording and submission (the game does that itself
too) or after it (then the GPU may have read either). --at prints what differs between the frames around a time and the
frames before it. Times count from the first frame; --clock prints that frame's performance counter in seconds, the clock
flash_watch prints as its start.

A report (docs/support.md) has a 64x36 brightness picture of each frame DLSS drew: its flashes (light that changes and returns)
and flips (light that changes and stays while the camera moves little) are listed with the passes that changed at that moment:
how often they were drawn, and constants or textures that hardly ever changed before. The parts of the light that changed
come from small pictures of what the lighting passes read (PARTS; docs/recon.md, "The lighting of a frame").
--sheet <file.png> (needs Pillow) shows the frames around the strongest ones. It also has what DLSS and Frame Generation did
in each frame. The pictures are of rendered frames: a fault without a trace in them can still be in the generated ones.
"depth target" lines count the triangles drawn into a shadow map (or its part) in a frame.
"""
import argparse
import struct
import zipfile
from collections import Counter, defaultdict
from pathlib import Path

import numpy as np

MOST = 120  # frames
# FrameFacts in src/light_watch.hpp
STATES = {1: "DLSS", 2: "DLSS history reset", 4: "Ray Reconstruction", 8: "Frame Generation scene", 16: "Frame Generation UI",
          32: "Frame Generation on"}
# The small pictures of LightForReport in src/addon.cpp; the first four are the channels of the game's shadow mask.
PARTS = ("mask: ambient occlusion", "mask: second occlusion", "mask: blue, always 1", "mask: the sun's shadow", "surrounding light, diffuse",
         "surrounding light, mirrored", "all light, diffuse", "all light, mirrored")
LIGHT = ("Light", "EnvMap", "Shadow", "ScreenSpaceAO")  # LightWatch::IsLight


def load(path):
    return read(path)[:2]


def read(path, parts=None):
    """Names, frames, pipelines made: (name, clock when done, ms compiling, ms of ours), and pictures by frame number.
    `parts` is a dict to fill with the small pictures: frame number -> (which are there, one bit each; pictures as in PARTS).

    A frame is (number, clock, values, draws, overwritten); values are the camera, the two exposures and, since LWT4, the state
    (STATES) and the size the scene was rendered at. A draw is (name, frames since it was recorded, count, instances, constants,
    textures); constants are register -> (state, bytes when recorded, bytes when submitted), with 128 added to a vertex shader's
    register, and textures register -> resource (since LWT5). Overwritten are constants that changed after the submission:
    (name, which of the frame's passes of that name, register, bytes at the frame's end).
    Compiling is below 0 for a pipeline the game loaded ready-made from its pipeline library: ReShade reports those
    without the event that starts the clock.
    """
    if zipfile.is_zipfile(path):
        with zipfile.ZipFile(path) as z:
            data = z.read("lighting.bin")
    else:
        data = Path(path).read_bytes()
    version = data[:4]
    if version not in (b"LWT1", b"LWT2", b"LWT3", b"LWT4", b"LWT5"):
        raise SystemExit(f"{path}: not a lightwatch file")
    names, frames, draws, late_changes, made, pictures, at = {}, [], [], [], [], {}, 4
    try:
        while at < len(data):
            kind = data[at:at + 1]
            at += 1
            if kind == b"N":
                i, n = struct.unpack_from("<2I", data, at)
                names[i] = data[at + 8:at + 8 + n].decode("ascii", "replace")
                at += 8 + n
            elif kind == b"D":
                i, late, count, instances = struct.unpack_from("<4I", data, at)
                at += 16
                if version == b"LWT5":
                    textures = {data[k]: struct.unpack_from("<Q", data, k + 1)[0] for k in range(at + 1, at + 1 + 9 * data[at], 9)}
                    at += 1 + 9 * data[at]
                else:  # t0 to t7, read by the shader or not: mostly what other draws had left there
                    textures = {}
                    at += 0 if version == b"LWT1" else 64
                buffers = data[at]
                at += 1
                constants = {}
                for _ in range(buffers):
                    reg, state, size = struct.unpack_from("<2BH", data, at)
                    at += 4
                    first = data[at:at + size]
                    at += size
                    second = first
                    if state == 1:
                        second = data[at:at + size]
                        at += size
                    constants[reg] = (state, first, second)
                draws.append((i, late, count, instances, constants, textures))
            elif kind == b"C":  # a pass kept only as a count
                i, count, instances = struct.unpack_from("<3I", data, at)
                at += 12
                draws.append((i, 0, count, instances, {}, {}))
            elif kind == b"X":  # constants of a submitted pass that were different at the frame's end
                i, nth, reg, size = struct.unpack_from("<IHBH", data, at)
                late_changes.append((i, nth, reg, data[at + 9:at + 9 + size]))
                at += 9 + size
            elif kind == b"V":  # tenths of a stop above 2^-14
                frame, width, height = struct.unpack_from("<Q2H", data, at)
                at += 12
                pictures[frame] = np.frombuffer(data, np.uint8, width * height, at).reshape(height, width)
                at += width * height
            elif kind == b"W":  # in the same steps
                frame, width, height, cells = struct.unpack_from("<Q2HB", data, at)
                at += 13
                if parts is not None:
                    parts[frame] = (cells, np.frombuffer(data, np.uint8, width * height, at).reshape(height, len(PARTS), -1).swapaxes(0, 1))
                at += width * height
            elif kind == b"P":
                made.append(struct.unpack_from("<Id2f", data, at))
                at += 20
            elif kind == b"F":
                layout = "<Qd5fI2H" if version in (b"LWT4", b"LWT5") else "<Qd5f"
                frame, time, *values = struct.unpack_from(layout, data, at)
                at += struct.calcsize(layout)
                frames.append((frame, time, values, draws, late_changes))
                draws, late_changes = [], []
            elif kind != b"S":
                raise SystemExit(f"{path}: unknown record {kind} at {at}")
    except struct.error:
        pass  # the last frame was cut off
    return names, frames, [(names.get(i, "?"), *rest) for i, *rest in made], pictures


def report_states(frames, time):
    """What DLSS and Frame Generation did, and when that or the exposure changed."""
    state = np.array([f[2][5] for f in frames])
    print("frames with: " + ", ".join(f"{name} {np.count_nonzero(state & bit)}" for bit, name in STATES.items())
          + f" (of {len(frames)})")
    changes = []
    for bit, name in STATES.items():
        on = (state & bit) != 0
        if bit == 2:
            changes += [(k, name) for k in np.flatnonzero(on)]
        else:
            changes += [(k + 1, f"{name} {'back' if on[k + 1] else 'missing'}") for k in np.flatnonzero(np.diff(on.astype(int)))]
    size = [f"{f[2][6]}x{f[2][7]}" for f in frames]
    changes += [(k, f"render size {size[k - 1]} -> {size[k]}") for k in range(1, len(size)) if size[k] != size[k - 1]]
    exposure = np.log2(np.maximum([f[2][3] for f in frames], 1e-9))
    changes += [(k + 1, f"exposure by {exposure[k + 1] - exposure[k]:+.2f} stops in one frame")
                for k in np.flatnonzero(np.abs(np.diff(exposure)) > 0.15)]
    for k, what in sorted(changes)[:40]:
        print(f"   {time[k]:.3f} s: {what}")
    if len(changes) > 40:
        print(f"   ... {len(changes) - 40} more changes")


def light_changes(pictures, numbers):
    """(score, first frame, last frame or None for a flip, share of the picture, stops) of light that changed in place."""
    known = [n for n in numbers if n in pictures]
    if len(known) < 40:
        return []
    p = np.stack([pictures[n] for n in known]).astype(np.float32) / 10
    p = p.reshape(len(p), p.shape[1] // 2, 2, p.shape[2] // 2, 2).mean((2, 4)).reshape(len(p), -1)
    found = []
    for gap in (1, 2, 4, 8, 12):  # shown frames the light stays changed
        before, inside, after = p[:-gap - 1], p[1:-gap], p[gap + 1:]
        there, back = inside - before, inside - after
        hit = (np.minimum(np.abs(there), np.abs(back)) > 0.2) & (there * back > 0) & (np.abs(after - before) < 0.1)
        for i in np.flatnonzero(hit.mean(1) > 0.05):
            stops, end = float(np.median(there[i][hit[i]])), i + 1
            while end < i + gap and np.median(p[end + 1][hit[i]] - p[i][hit[i]]) / stops > 0.5:
                end += 1
            found.append((float(np.abs(there[i][hit[i]]).sum()), known[i + 1], known[end], float(hit[i].mean()), stops))
    calm = np.abs(np.diff(p, axis=0)).mean(1)
    for i in range(12, len(p) - 13):
        step = p[i + 1] - p[i]
        lasting = np.median(p[i + 1:i + 13], 0) - np.median(p[i - 11:i + 1], 0)
        hit = (np.abs(step) > 0.2) & (np.abs(lasting) > 0.2) & (step * lasting > 0)
        # a camera cut also changes everything at once, and moving pictures keep changing after it
        if hit.mean() > 0.08 and calm[i] > 4 * np.median(calm[i - 10:i + 11]):
            found.append((float(np.abs(step[hit]).sum()), known[i + 1], None, float(hit.mean()), float(np.median(step[hit]))))
    kept = []
    for f in sorted(found, key=lambda f: -f[0]):
        if all(abs(f[1] - k[1]) > 12 for k in kept):
            kept.append(f)
    return kept[:12]


def changed_parts(pictures, parts, first):
    """(name, stops, frame against `first`) of each part of the light that jumped with the finished picture at frame `first`."""
    at = [n for n in range(first - 40, first + 3) if n in parts]
    before = max((n for n in pictures if n < first), default=None)
    if before is None or len(at) < 8:
        return None
    step = (pictures[first].astype(np.float32) - pictures[before]) / 10
    step = step.reshape(step.shape[0] // 2, 2, step.shape[1] // 2, 2).mean((1, 3))
    where = np.abs(step) > max(0.15, 0.5 * np.abs(step).max())
    found = []
    for k, name in enumerate(PARTS):
        jumps = {b: float(np.median((parts[b][1][k].astype(np.float32) - parts[a][1][k])[where])) / 10
                 for a, b in zip(at, at[1:]) if parts[a][0] & parts[b][0] & 1 << k}
        near = {n: v for n, v in jumps.items() if n >= first - 3}  # the lighting is recorded up to a few frames ahead
        if not near:
            continue
        n = max(near, key=lambda n: abs(near[n]))
        usual = np.median([abs(v) for v in jumps.values()])
        if abs(near[n]) > max(0.08, 4 * usual):
            found.append((name, near[n], n - first))
    return found


def register(reg):
    return f"vertex b{reg - 128}" if reg >= 128 else f"b{reg}"


def differing(first, second):
    return [k // 4 for k in range(0, min(len(first), len(second)), 4) if first[k:k + 4] != second[k:k + 4]]


def pass_changes(frames, names):
    """The changes of each lighting pass from one frame to the next, a list for each frame: (pass, which of them, what, detail).

    Passes are matched by their order, so a pass drawn more or less often than in the frame before is left out: the counts show
    that.
    """
    before, result = {}, []
    for _, _, _, draws, _ in frames:
        now = defaultdict(list)
        for i, _, _, _, constants, textures in draws:
            if constants or textures:
                now[i].append((constants, textures))
        found = []
        for i, passes in now.items():
            if len(before.get(i, ())) != len(passes):
                continue
            for nth, (old, new) in enumerate(zip(before[i], passes)):
                found += [(names[i], nth, register(reg), f"floats {differing(old[0][reg][2], new[0][reg][2])[:12]}")
                          for reg in new[0] if reg in old[0] and old[0][reg][2] != new[0][reg][2]]
                found += [(names[i], nth, f"t{reg}", "another texture") for reg in new[1] if old[1].get(reg) != new[1][reg]]
        result.append(found)
        before = now
    return result


def sheet(path, pictures, changes):
    from PIL import Image
    rows = []
    for _, first, last, _, _ in changes[:8]:
        around = [n for n in range(first - 3, (last or first) + 5) if n in pictures]
        around = around[:5] + around[-5:] if len(around) > 10 else around
        row = [np.kron(pictures[n], np.ones((3, 3), np.uint8)) for n in around]
        row += [np.zeros((108, 192), np.uint8)] * (10 - len(row))
        rows.append(np.hstack([np.pad(r, 2) for r in row]))
    if rows:
        Image.fromarray(np.vstack(rows)).save(path)


def dropouts(series):
    """(first, last + 1, usual, seen) of each run of 1 to MOST frames that differs from equal values on both sides."""
    edges = np.flatnonzero(np.diff(series)) + 1
    starts = np.r_[0, edges, len(series)]
    found = []
    for k in range(1, len(starts) - 2):
        a, b = starts[k], starts[k + 1]
        if b - a <= MOST and series[a - 1] == series[b]:
            found.append((a, b, int(series[b]), int(series[a])))
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("file")
    parser.add_argument("--at", type=float, nargs="*", default=[])
    parser.add_argument("--clock", action="store_true")
    parser.add_argument("--sheet")
    args = parser.parse_args()
    parts = {}
    names, frames, made, pictures = read(args.file, parts)
    if len(frames) < 3:
        raise SystemExit("fewer than 3 frames")
    clock = np.array([f[1] for f in frames])
    time = clock - clock[0]
    print(f"{len(frames)} frames, {time[-1]:.1f} s, {(len(frames) - 1) / time[-1]:.0f}/s"
          + (f", first frame at {clock[0]:.6f}" if args.clock else ""))
    step = np.diff(time) * 1000
    print("longest frames: " + ", ".join(f"{step[i]:.0f} ms at {time[i + 1]:.2f} s" for i in np.argsort(-step)[:8]))
    fresh = [m for m in made if m[2] >= 0]
    print(f"pipelines: {len(fresh)} compiled ({sum(m[2] for m in fresh):.0f} ms), {len(made) - len(fresh)} loaded ready-made; "
          f"ours {sum(m[3] for m in made):.0f} ms")
    for name, at, compiled, ours in sorted(fresh, key=lambda m: -m[2])[:12]:
        print(f"   {at - clock[0]:.3f} s: {name} compiled in {compiled:.1f} ms, ours {ours:.1f} ms")
    if len(frames[0][2]) > 5:
        report_states(frames, time)
    counts = np.zeros((len(names), len(frames)), np.int32)
    changed, overwritten = defaultdict(list), defaultdict(list)
    for f, (_, _, _, draws, late_changes) in enumerate(frames):
        for i, _, _, instances, constants, _ in draws:
            counts[i, f] += max(instances, 1)
            for reg, (state, first, second) in constants.items():
                if state == 1:
                    changed[names[i], reg, tuple(differing(first, second))].append(f)
        for i, nth, reg, last in late_changes:
            own = [d for d in draws if d[0] == i]
            now = own[nth][4][reg][2] if nth < len(own) and reg in own[nth][4] else b""
            overwritten[names[i], reg, tuple(differing(now, last))].append(f)
    light = [i for i, n in names.items() if any(part in n for part in LIGHT) and counts[i].max() > 0]
    print("lighting passes (draws per frame: least, median, most):")
    for i in sorted(light, key=lambda i: names[i]):
        print(f"   {names[i]}: {counts[i].min()}, {np.median(counts[i]):.0f}, {counts[i].max()}")
    print("short dropouts:")
    events = [(a, b, names[i], usual, seen) for i in range(len(names)) for a, b, usual, seen in dropouts(counts[i])]
    noisy = Counter(e[2] for e in events)
    for a, b, name, usual, seen in sorted(events):
        if noisy[name] <= 12 or ("Light" in name and noisy[name] <= 40):
            print(f"   {time[a]:.3f} s, {b - a} frames ({1000 * (time[b] - time[a]):.0f} ms): {name} {usual} -> {seen}")
    if any(n > 12 for n in noisy.values()):
        print("   changing all the time: " + ", ".join(f"{n} ({c})" for n, c in noisy.most_common(12) if c > 12))
    if pictures:
        order = {f[0]: k for k, f in enumerate(frames)}
        changes = light_changes(pictures, [f[0] for f in frames])
        turns = pass_changes(frames, names) if changes else []
        print(f"light in the {len(pictures)} pictures:" + ("" if changes else " no sudden changes"))
        for _, first, last, share, stops in sorted(changes, key=lambda c: c[1]):
            k = order[first]
            moved = np.linalg.norm(np.subtract(frames[k][2][:3], frames[max(k - 1, 0)][2][:3]))
            kind = f"flash, {last - first + 1} frames" if last is not None else "flip"
            print(f"   {time[k]:.3f} s: {kind}, {100 * share:.0f}% of the picture by {stops:+.1f} stops, camera moved {moved:.2f}")
            for f in range(max(1, k - 3), min(len(frames), k + 2)):
                turned = np.flatnonzero(counts[:, f] != counts[:, f - 1])
                passes = [f"{names[i]} {counts[i, f - 1]}->{counts[i, f]}" for i in turned
                          if any(w in names[i] for w in ("Light", "EnvMap", "Shadow", "ToneMap", "depth target"))]
                if passes:
                    print(f"      frame {f - k:+d}: " + ", ".join(passes[:8]))
                usual = Counter(c[:3] for g in range(max(1, k - 60), k - 3) for c in turns[g])
                odd = [f"{name} no. {nth + 1} {what} ({detail})" for name, nth, what, detail in turns[f] if usual[name, nth, what] <= 3]
                if odd:
                    print(f"      frame {f - k:+d}, rarely changed before: " + "; ".join(odd[:6]) + (f"; {len(odd) - 6} more" if len(odd) > 6 else ""))
                if frames[f][4]:
                    print(f"      frame {f - k:+d}, overwritten after submission: "
                          + "; ".join(f"{names[i]} no. {nth + 1} {register(reg)}" for i, nth, reg, _ in frames[f][4][:6]))
            jumped = changed_parts(pictures, parts, first)
            if jumped is not None:
                print("      parts of the light: " + (", ".join(f"{name} {stops:+.2f} stops (frame {at:+d})" for name, stops, at in jumped)
                                                      or "none jumped"))
        if args.sheet:
            sheet(args.sheet, pictures, changes)
    for title, found in (("before submission", changed), ("after submission, so the GPU may have read either", overwritten)):
        print(f"constants overwritten {title}:" + ("" if found else " none"))
        for (name, reg, where), at in sorted(found.items(), key=lambda e: -len(e[1]))[:20]:
            print(f"   {name} {register(reg)}, floats {list(where)[:12]}: {len(at)} times, first at {time[at[0]]:.3f} s")
    for moment in args.at:
        f = int(np.argmin(np.abs(time - moment)))
        before = counts[:, max(0, f - 30):max(1, f - 5)]
        print(f"frame at {time[f]:.3f} s, camera {[round(v, 2) for v in frames[f][2][:3]]}, exposure {frames[f][2][3]:.3f}, "
              f"against the half second before:")
        usual = np.median(before, 1)
        for i in np.flatnonzero(counts[:, f] != usual):
            print(f"   {names[i]}: {usual[i]:.0f} -> {counts[i, f]}")


if __name__ == "__main__":
    main()
