"""CPU-only checks for the preset sweep validator. Run python -m unittest in this folder.
SPDX-License-Identifier: MIT
"""

import csv
import tempfile
import unittest
from pathlib import Path

import summarize as bench


def write_run(folder, feature="SR", choices=None, width=1920, change=None):
    folder.mkdir()
    rows, log = [], []
    tag = "NgxDltss::" if feature == "SR" else "NgxRayReconstruction::"
    for mode, token in bench.MODE.items():
        for requested in choices or bench.PRESETS[feature]:
            letter = requested if requested != "Default" else ("K" if feature == "SR" else "F")
            log.append(f"CASE {feature} {mode} {requested}")
            log.append(f"Other:: ({token}) Preset X")
            log.append(f"{tag} ({token}) Preset_{letter}")
            row = dict(feature=feature, mode=mode, requested=requested, n=300, mean_ms=2,
                       min_ms=1, median_ms=2, p95_ms=3, p99_ms=4, ngx_mib=500)
            for axis, size in (("w", width), ("h", 1080)):
                n = int(size * bench.SCALES[mode] / 4 + .5) * 4
                row["create_" + axis] = row["input_" + axis] = n
            rows.append(row)
    if change:
        change(rows, log)
    (folder / "preset.log").write_text("\n".join(log), encoding="utf-8")
    with (folder / "result.csv").open("w", encoding="utf-8", newline="") as fp:
        writer = csv.DictWriter(fp, fieldnames=list(rows[0]))
        writer.writeheader()
        writer.writerows(rows)
    return folder


class Matrix(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_two_directions_and_rr(self):
        def reverse(rows, _):
            rows.reverse()
            for row in rows:
                row["median_ms"] = 2.5
        data = list(bench.summarize([write_run(self.root / "a"), write_run(self.root / "b", change=reverse),
                                     write_run(self.root / "rr", feature="RR")]))
        self.assertEqual(len(data), 45)
        self.assertEqual(data[0]["evaluations"], 600)
        self.assertEqual(data[0]["median_ms"], 2.25)
        self.assertEqual(data[0]["reported"], "K")
        self.assertEqual(data[25]["reported"], "F")

    def test_reject_bad_evidence(self):
        mutations = [
            lambda r, l: r.pop(),
            lambda r, l: r.append(r[0]),
            lambda r, l: r[1].update(p99_ms="nan"),
            lambda r, l: r[1].update(p95_ms=.8),
            lambda r, l: r[2].update(create_w=1024),
            lambda r, l: r[7].update(create_h=101, input_h=101),
            lambda r, l: l.pop(),
            lambda r, l: l.append("NgxDltss:: (UltraPerf) Using DRS Overridden Preset Preset_M"),
            lambda r, l: l.append("NgxDltss:: (UltraPerf) App hint Preset J"),
            lambda r, l: l.append("CASE broken"),
        ]
        for n, mutation in enumerate(mutations):
            with self.subTest(case=n), self.assertRaises(ValueError):
                bench.read_run(write_run(self.root / str(n), change=mutation))

    def test_separate_runs(self):
        a = write_run(self.root / "a")
        b = write_run(self.root / "b", width=2560)
        c = write_run(self.root / "c", choices=["E", "F", "K"])
        self.assertEqual(len(bench.read_run(c)), 15)
        for run in (b, c):
            with self.assertRaises(ValueError):
                list(bench.summarize([a, run]))


if __name__ == "__main__":
    unittest.main()
