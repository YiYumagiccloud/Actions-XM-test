"""Validate DLSS matrix results against NGX messages, then summarize repeated runs.

Example: python summarize.py --out results run-A run-B
Each directory holds result.csv (stdout) and preset.log (stderr). Group by
resolution and sweep type using separate invocations. No driver paths or raw logs are exported.
SPDX-License-Identifier: MIT
"""

import argparse
import csv
import math
import re
from collections import defaultdict
from pathlib import Path
from statistics import median

MODE = {"DLAA": "DLAA", "Quality": "Quality", "Balanced": "Balanced",
        "Performance": "Perf", "UltraPerf": "UltraPerf"}
PRESETS = {"SR": ["Default", "J", "K", "L", "M"], "RR": ["Default", "D", "E", "F"]}
SCALES = {"DLAA": 1, "Quality": .67, "Balanced": .58, "Performance": .5, "UltraPerf": 1/3}
METRICS = ("mean_ms", "median_ms", "min_ms", "p95_ms", "p99_ms", "ngx_mib")


def models(log):
    case = None
    results = {}
    for line in log.splitlines():
        if line.startswith("CASE "):
            case = tuple(line.split()[1:])
            if len(case) != 3 or case[0] not in PRESETS or case[1] not in MODE:
                raise ValueError(f"unexpected case {case}")
            if case in results:
                raise ValueError(f"duplicate case {case}")
            results[case] = None
        if not case:
            continue
        feature, mode, _ = case
        tag = "NgxDltss::" if feature == "SR" else "NgxRayReconstruction::"
        if tag not in line or f"({MODE[mode]})" not in line:
            continue
        match = re.search(r"Preset[ _]([A-Z])\s*$", line)
        if "DRS Over" in line:
            raise ValueError(f"driver override in {case}")
        if match:
            if results[case] not in (None, match[1]):
                raise ValueError(f"ambiguous model in {case}")
            results[case] = match[1]
    return results


def read_run(path):
    actual = models((path / "preset.log").read_text(encoding="utf-8", errors="replace"))
    with (path / "result.csv").open(encoding="utf-8-sig", newline="") as stream:
        data = list(csv.DictReader(stream))
    if not data:
        raise ValueError("empty run")
    feature = data[0]["feature"]
    choices = PRESETS[feature]
    if feature == "SR" and {row["requested"] for row in data} == {"E", "F", "K"}:
        choices = ["E", "F", "K"]
    expected = {(feature, m, p) for m in MODE for p in choices}
    if set(actual) != expected:
        raise ValueError("missing or unexpected case in log")
    native = next((row for row in data if row["mode"] == "DLAA"), None)
    if native is None:
        raise ValueError("missing native control")
    for row in data:
        key = row["feature"], row["mode"], row["requested"]
        if key not in expected:
            raise ValueError(f"duplicate or unexpected {key}")
        expected.remove(key)
        model = actual[key]
        if not model or key[2] not in ("Default", model):
            raise ValueError(f"{key} reported {model!r}")
        row["reported"] = model
        for name in METRICS:
            v = float(row[name])
            if not (math.isfinite(v) and v > 0):
                raise ValueError(f"invalid {name} for {key}")
        if not (float(row["min_ms"]) <= float(row["median_ms"]) <= float(row["p95_ms"]) <= float(row["p99_ms"])):
            raise ValueError(f"invalid timing distribution for {key}")
        if int(row["n"]) <= 0:
            raise ValueError(f"invalid evaluation count for {key}")
        for axis in ("w", "h"):
            size = int(native["input_" + axis])
            target = size if key[1] == "DLAA" else 4 * math.floor(size * SCALES[key[1]] / 4 + .5)
            if not (0 < target == int(row["input_" + axis]) == int(row["create_" + axis])):
                raise ValueError(f"invalid {axis} extent for {key}")
    if expected:
        raise ValueError(f"missing cases {expected}")
    return data


def summarize(paths):
    groups = defaultdict(list)
    size = None
    sweep = {}
    for path in paths:
        try:
            rows = read_run(path)
        except (ValueError, KeyError) as err:
            raise ValueError(f"bad result in {path}: {err}") from err
        feature = rows[0]["feature"]
        choices = {row["requested"] for row in rows}
        if sweep.setdefault(feature, choices) != choices:
            raise ValueError("run legacy and matrix SR summaries separately")
        for row in rows:
            if row["mode"] == "DLAA":
                output = row["input_w"], row["input_h"]
                if size and output != size:
                    raise ValueError("mixed output resolutions")
                size = output
            groups[row["feature"], row["mode"], row["requested"]].append(row)
    for (feature, mode, requested), rows in groups.items():
        metrics = [float(row["median_ms"]) for row in rows]
        row = rows[0]
        for name in ("input_w", "input_h", "n", "reported"):
            if any(x[name] != row[name] for x in rows):
                raise ValueError(f"inconsistent {name} across runs")
        yield dict(output_w=size[0], output_h=size[1], feature=feature, mode=mode, requested=requested,
                   reported=row["reported"], input_w=row["input_w"], input_h=row["input_h"],
                   passes=len(rows), evaluations=len(rows)*int(row["n"]), median_ms=round(median(metrics), 6),
                   min_run_ms=min(metrics), max_run_ms=max(metrics),
                   median_p95_ms=round(median(float(x["p95_ms"]) for x in rows), 6),
                   ngx_mib=round(median(float(x["ngx_mib"]) for x in rows), 3))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runs", type=Path, nargs="+")
    parser.add_argument("--out", type=Path, required=True, help="Destination CSV")
    args = parser.parse_args()
    if len(set(path.resolve() for path in args.runs)) != len(args.runs):
        parser.error("duplicate run directory")
    records = list(summarize(args.runs))
    with args.out.open("w", encoding="utf-8", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=list(records[0]))
        writer.writeheader()
        writer.writerows(records)
