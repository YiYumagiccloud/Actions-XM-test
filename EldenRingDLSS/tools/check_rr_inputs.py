"""Sanity-check an Elden Ring 'rrdump NAME' at its active render extent.

Usage: python check_rr_inputs.py path/to/shots/NAME [path/to/shots/NAME2 ...]
Requires NumPy. Check capture metadata, finiteness, encoding, sky agreement
and motion magnitude. The frame IDs are CPU recording times. Check the queue
counters from 'rr' as well and use a pan to validate motion sign and scale.

SPDX-License-Identifier: MIT
"""
import argparse
from pathlib import Path

import numpy as np

LAYOUT = {
    "color": ((26,), "<u4", 1),
    "depth": ((19, 20, 21, 39, 40, 41), "<f4", 1),
    "normal": ((10,), "<f2", 4),
    "diffuse": ((28,), "u1", 4),
    "specular": ((28,), "u1", 4),
    "mv": ((34,), "<f2", 2),
}


def read(prefix, require_hint=False):
    def stem(key):
        return prefix.with_name(prefix.name + "_" + key)

    metadata = {key: stem(key).with_suffix(".txt").read_text().split() for key in LAYOUT}
    w, h, dx, dy, frame, guides, *optional = metadata["mv"][5:]
    w, h, dx, dy = int(w), int(h), float(dx), float(dy)
    if not (w > 0 and h > 0 and abs(dx) <= 0.5 and abs(dy) <= 0.5 and
            int(guides) > 0 and abs(int(frame) - int(guides)) <= 1):
        raise ValueError(f"invalid size, jitter or guide age ({w}x{h}, {dx}, {dy}, {frame}, {guides})")
    print(prefix.name, f"{w}x{h}, frame {frame}, jitter {dx}, {dy}")
    data = {}
    for key, (formats, dtype, channels) in LAYOUT.items():
        width, height, fmt, index = map(int, metadata[key][:4])
        if index != 0 or fmt not in formats or w > width or h > height:
            raise ValueError(f"{key} storage {metadata[key]}")
        # The game allocates full-size surfaces. RR reads the active top-left subrect.
        if key in ("normal", "depth", "diffuse", "specular") and metadata[key][:2] != metadata["normal"][:2]:
            raise ValueError(f"{key} storage differs from the normal buffer")
        raw = np.fromfile(stem(key).with_suffix(".bin"), dtype=dtype).reshape(height, width, channels)
        data[key] = raw[:h, :w].squeeze(axis=2) if channels == 1 else raw[:h, :w]
    hint = stem("responsivity").with_suffix(".bin")
    # Ignore a stale optional buffer if a capture name was reused after disabling the hint.
    if require_hint and optional == ["0"]:
        raise ValueError("RR did not receive the requested hint")
    if (optional and optional != ["0"]) or (not optional and (hint.exists() or require_hint)):
        header = tuple(map(int, hint.with_suffix(".txt").read_text().split()[:4]))
        if header != (w, h, 54, 0):
            raise ValueError(f"wrong size or format for RR hint {header}")
        data["hint"] = np.fromfile(hint, dtype="<f2").reshape(h, w)
        if optional:
            data["strength"] = float(optional[0])
            for key in ("coverage", "stencil"):
                width, height, fmt, seq = map(int, stem(key).with_suffix(".txt").read_text().split()[:4])
                if w > width or h > height or fmt not in (60, 61, 62) or seq != 0:
                    raise ValueError(f"unexpected {key} storage or frame number")
                raw = np.fromfile(stem(key).with_suffix(".bin"), dtype="u1").reshape(height, width)
                data[key] = raw[:h, :w]
        if require_hint and not (data["hint"] < 0).any():
            raise ValueError("expected a non-empty foliage mask in this view")
    reference = stem("taadepth").with_suffix(".bin")
    if reference.exists():
        width, height = map(int, reference.with_suffix(".txt").read_text().split()[:2])
        other = np.fromfile(reference, dtype="<f4").reshape(height, width)[:h, :w]
        delta = data["depth"] != other
        print(f"TAA depth differs on {int(delta.sum()):,} pixels, "
              f"{int(np.count_nonzero(delta & (data['depth'] == 0))):,} over sky")
    return data


def check(data):
    depth = data["depth"]
    h, w = depth.shape
    normal = data["normal"].astype(np.float32)
    roughness = normal[:, :, 3]
    length = np.linalg.norm(normal[:, :, :3], axis=2)
    motion = data["mv"].astype(np.float32) * -h
    distance = np.linalg.norm(motion, axis=2)
    color = data["color"]
    # B10, G11 and R11 all use exponent 31 for Inf/NaN.
    bad_color = ((color >> 27) == 31) | (((color >> 17) & 31) == 31) | (((color >> 6) & 31) == 31)
    sky = depth == 0
    sky_guides = ((length == 0) & (roughness == 0) &
                  np.all((data["diffuse"][:, :, :3] == 127) | (data["diffuse"][:, :, :3] == 128), axis=2) &
                  np.all(data["specular"][:, :, :3] == 0, axis=2))
    bad_normal = (~sky) & (np.abs(length - 1) > 0.001)
    errors = {
        "color": np.count_nonzero(bad_color),
        "depth": np.count_nonzero(~np.isfinite(depth) | (depth < 0) | (depth > 1)),
        "roughness": np.count_nonzero(~np.isfinite(roughness) | (roughness < 0) | (roughness > 1)),
        "normal": np.count_nonzero(~np.isfinite(length) | bad_normal),
        "mv": np.count_nonzero(~np.isfinite(distance)),
        "sky": np.count_nonzero(sky != sky_guides),
    }
    if "hint" in data:
        hint = data["hint"]
        active = hint < 0
        # The mask is non-positive and cannot request stability on fast motion.
        # Allow for floating-point rounding at the smoothstep cutoff.
        errors["hint"] = np.count_nonzero(~np.isfinite(hint) | (hint < -1) | (hint > 0) |
                                           (active & (distance > 1.351)))
        if "coverage" in data:
            # Independently verify the signed half-float texture against the two eligibility
            # inputs and motion. Allow half-float rounding but no writes outside coverage.
            leaf = (data["coverage"] > 127) & ((data["stencil"] & 3) == 3)
            t = np.clip((distance - 0.15) / 1.20, 0, 1)
            expected = np.where(leaf, -data["strength"] * (1 - t*t*(3 - 2*t)), 0)
            errors["mask"] = np.count_nonzero((active & ~leaf) | (np.abs(expected - hint) > 0.001))
        print(f"Foliage hint covers {active.sum():,} pixels ({active.mean():.2%}), "
              f"range [{hint.min()}, {hint.max()}]")
    errors = {name: int(value) for name, value in errors.items()}
    print(f"{w*h:,} pixels, {sky.sum():,} sky, bad values {errors}")
    if (~sky).any():
        print("Depth, roughness, diffuse, specular on geometry (min/median/max)")
        for name, values in (("depth", depth), ("roughness", roughness),
                             ("diffuse", data["diffuse"][:, :, :3].mean(axis=2) / 255),
                             ("specular", data["specular"][:, :, :3].mean(axis=2) / 255)):
            print(name, np.round(np.percentile(values[~sky], [0, 50, 100]), 6))
    print("Motion magnitude in render pixels (median/p95/p99/max)",
          np.round(np.percentile(distance, [50, 95, 99, 100]), 4))
    return not any(errors.values())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("prefix", type=Path, nargs="+")
    parser.add_argument("--require-hint", action="store_true", help="expect visible leaves and stability enabled")
    args = parser.parse_args()
    results = [check(read(prefix, args.require_hint)) for prefix in args.prefix]
    raise SystemExit(0 if all(results) else 1)
