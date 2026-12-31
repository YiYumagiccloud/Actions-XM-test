#!/usr/bin/env bash
# Compile both XeGTAO variants with DXC, rebuild assets/er_xegtao_twins.bin, and
# (optionally) build the add-on DLL.
#
#   tools/build_xegtao.sh              # shaders + table only
#   tools/build_xegtao.sh --dll        # also `cargo build --release`
#
# DXC is taken from $DXC (or `dxc` on PATH, or /tmp/bin/dxc). The compiled
# binaries land in /tmp/xegtao so the working tree only keeps the sources.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT_DIR="${XEGTAO_OUT:-/tmp/xegtao}"
mkdir -p "$OUT_DIR"

if [ -z "${DXC:-}" ]; then
    if command -v dxc >/dev/null 2>&1; then
        DXC="$(command -v dxc)"
    elif [ -x /tmp/bin/dxc ]; then
        DXC=/tmp/bin/dxc
    else
        echo "error: DXC not found; set DXC=/path/to/dxc" >&2
        exit 1
    fi
fi

echo "== compiling base variant =="
"$DXC" -T ps_6_0 -E main -Fo "$OUT_DIR/x_base.dxbc" "$ROOT/shaders/xegtao.hlsl"
echo "== compiling WithNormal variant =="
"$DXC" -T ps_6_0 -E main -DHAS_NORMAL -Fo "$OUT_DIR/x_wn.dxbc" "$ROOT/shaders/xegtao.hlsl"

echo "== rebuilding twin table =="
python3 "$ROOT/tools/build_xegtao_table.py" \
    --wn "$OUT_DIR/x_wn.dxbc" --base "$OUT_DIR/x_base.dxbc" \
    --out "$ROOT/assets/er_xegtao_twins.bin"

if [ "${1:-}" = "--dll" ]; then
    echo "== cargo build --release =="
    (cd "$ROOT" && cargo build --release)
fi

echo "done. To ship: rebuild DLL (cargo build --release) and repack ERRE.addon64 + ERRE.ini + er_gtao_twins.bin."
