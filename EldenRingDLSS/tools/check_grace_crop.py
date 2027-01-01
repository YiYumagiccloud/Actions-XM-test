"""Check a short 4K rest clip for enlargement of the top-left render area.

Use a stationary view with textured scenery, starting before pressing Rest.
Exit 1 for a detected crop, 0 for a complete fade with no match, 2 if inconclusive.
Requires FFmpeg, OpenCV and NumPy.
"""
# SPDX-License-Identifier: MIT

import argparse
import subprocess

import cv2
import numpy as np


def match(a, b, scale):
    h, w = a.shape
    patch = cv2.resize(a[:round(h * scale), :round(w * scale)], (w, h))
    # Avoid the compass, bottom prompts and central cursor.
    mask = np.zeros_like(patch)
    mask[h // 8:4 * h // 5, :] = 255
    mask[2 * h // 5:3 * h // 5, 2 * w // 5:3 * w // 5] = 0
    p = cv2.goodFeaturesToTrack(patch, 800, 0.005, 11, mask=mask)
    if p is None or len(p) < 100:
        return None
    q, ok, error = cv2.calcOpticalFlowPyrLK(patch, b, p, None, winSize=(21, 21), maxLevel=3)
    keep = (ok[:, 0] > 0) & (error[:, 0] < 18)
    if keep.sum() < 80:
        return None
    mat, inliers = cv2.estimateAffinePartial2D(p[keep], q[keep], ransacReprojThreshold=1.4)
    if mat is None or inliers.sum() < max(80, len(p) * 0.25):
        return None
    if np.max(np.abs(mat[:, :2] - np.eye(2))) > 0.04 or np.linalg.norm(mat[:, 2]) > 55:
        return None
    return int(inliers.sum()), len(p), np.linalg.norm(mat[:, 0]) / scale


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("video")
    ap.add_argument("--start", type=float, default=0)
    ap.add_argument("--scale", type=float, default=0.50, help="render fraction, e.g. 0.50")
    args = ap.parse_args()
    if not 0.3 <= args.scale <= 0.9:
        ap.error("Expected a render scale between 0.3 and 0.9")
    cmd = ["ffmpeg", "-nostdin", "-loglevel", "error", "-ss", str(args.start), "-i", args.video,
           "-t", "6", "-vf", "fps=60,scale=960:540:flags=area", "-pix_fmt", "gray",
           "-f", "rawvideo", "-"]
    frames = np.frombuffer(subprocess.check_output(cmd, timeout=45), np.uint8).reshape(-1, 540, 960)
    brightness = frames[:, :450, :870].mean(axis=(1, 2))
    dark = np.flatnonzero(brightness < 8)
    if not len(dark) or dark[0] < 10 or dark[-1] > len(frames) - 11:
        print("Inconclusive. Include the lead-in, fade to black and return to the menu.")
        return 2
    if min(np.median(brightness[:10]), np.median(brightness[-10:])) < 25:
        print("Inconclusive. Need visible scenery at both ends.")
        return 2
    # The scene comes back while the blur is still active. Compare the closing
    # edge in reverse so the reference is always the uncropped frame.
    edges = [
        ("fade-out", range(max(1, dark[0] - 90), dark[0]), False),
        ("fade-in", range(dark[-1] + 1, min(len(frames), dark[-1] + 91)), True),
    ]
    found = False
    for edge, indices, reverse in edges:
        for i in indices:
            a, b = frames[i - 1], frames[i]
            if cv2.absdiff(a, b).mean() < 10:
                continue
            result = match(b, a, args.scale) if reverse else match(a, b, args.scale)
            if result:
                n, total, zoom = result
                print(f"Crop at {args.start + i / 60:.3f} s ({edge}): {zoom:.3f}x, {n}/{total} landmarks.")
                found = True
                break
    if found:
        return 1
    if not match(frames[0], frames[1], 1.0) or not match(frames[-2], frames[-1], 1.0):
        print("Inconclusive. Need stable, textured scenery.")
        return 2
    print(f"No sudden top-left {1 / args.scale:.2f}x crop detected on either edge of the fade.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
