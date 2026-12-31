#!/usr/bin/env python3
"""Rebuild assets/er_xegtao_twins.bin from the compiled XeGTAO shaders.

The twin table (`ERGTATW1`) has the same 4 keys / original lengths as
assets/er_gtao_twins.bin (FSS GTAO). Entries are:
   0 = ScreenSpaceAO2_ReProj              (kept FSS)
   1 = ScreenSpaceAO2_WithNormal          -> x_wn.dxbc   (XeGTAO, HAS_NORMAL)
   2 = ScreenSpaceAO2                     -> x_base.dxbc (XeGTAO, no normal)
   3 = ScreenSpaceAO2_WithNormalReProj    (kept FSS)

Usage:
    python3 tools/build_xegtao_table.py [--wn PATH] [--base PATH] [--out PATH]
Exit code is non-zero if either compiled shader is missing or not a DXBC blob.
"""
import argparse
import struct
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_SRC = ROOT / "assets" / "er_gtao_twins.bin"
DEFAULT_OUT = ROOT / "assets" / "er_xegtao_twins.bin"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--src", type=Path, default=DEFAULT_SRC,
                    help="base FSS table (assets/er_gtao_twins.bin)")
    ap.add_argument("--wn", type=Path, default=Path("/tmp/xegtao/x_wn.dxbc"),
                    help="WithNormal variant output from dxc -DHAS_NORMAL")
    ap.add_argument("--base", type=Path, default=Path("/tmp/xegtao/x_base.dxbc"),
                    help="base variant output from dxc")
    ap.add_argument("--out", type=Path, default=DEFAULT_OUT)
    args = ap.parse_args()

    repl = {1: args.wn, 2: args.base}
    for idx, path in repl.items():
        if not path.is_file():
            print(f"error: missing compiled shader {path} (entry {idx})", file=sys.stderr)
            return 2

    g = args.src.read_bytes()
    if g[:8] != b"ERGTATW1":
        print("error: base table is not ERGTATW1", file=sys.stderr)
        return 2
    version, count = struct.unpack_from("<II", g, 8)
    if count != 4:
        print(f"error: expected 4 entries, got {count}", file=sys.stderr)
        return 2

    entries = []
    for i in range(count):
        base = 16 + i * 28
        key = g[base:base + 16]
        off, rl, ol = struct.unpack_from("<III", g, base + 16)
        blob = g[off:off + rl]
        if i in repl:
            blob = repl[i].read_bytes()
            if blob[:4] != b"DXBC":
                print(f"error: {repl[i]} is not a DXBC container", file=sys.stderr)
                return 2
            rl = len(blob)
        entries.append((key, rl, ol, blob))

    hdr_len = 16 + count * 28
    body = b""
    recs = b""
    for key, rl, ol, blob in entries:
        recs += key + struct.pack("<III", hdr_len + len(body), rl, ol)
        body += blob
    out = b"ERGTATW1" + struct.pack("<II", version, count) + recs + body
    args.out.write_bytes(out)

    print(f"wrote {args.out} ({len(out)} bytes)")
    for i, (_key, rl, ol, _blob) in enumerate(entries):
        tag = "replaced" if i in repl else "kept FSS"
        print(f"  entry {i}: {rl} bytes ({tag}, original length {ol})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
