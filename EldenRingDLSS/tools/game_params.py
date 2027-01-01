"""Reads the game's graphics parameters of an area from its archives (lighting, fog, shadows, AO, ray tracing distances), without starting it.

    python tools/game_params.py <file> [part of a group's or field's name ...]

Files are /param/drawparam/<file>.gparam.dcx: default, mapbase (what every map starts from), m10_00_0000 (Stormveil Castle), s10_00_0010 (a
cutscene) and so on; UXM's EldenRingDictionary.txt lists all 845. A field has one value per setting of the area (time of day, room, camera).
Needs what tools/game_shaders.py needs.
"""
import struct
import sys

from game_shaders import read_file, unpack

# type -> format, bytes from one value to the next
KINDS = {1: ("b", 1), 2: ("h", 2), 3: ("i", 4), 5: ("?", 1), 7: ("I", 4), 9: ("f", 4), 11: ("?", 1), 12: ("2f", 16), 13: ("3f", 16), 14: ("4f", 16), 15: ("4B", 4)}


def text_at(data, at):
    end = at
    while data[end:end + 2] != b"\0\0":
        end += 2
    return data[at:end].decode("utf-16-le"), end + 2


def groups(data):
    """A GPARAM file (version 5): group name -> [(field, values)]."""
    if data[:8] != "filt".encode("utf-16-le") or struct.unpack_from("<i", data, 8)[0] != 5:
        raise SystemExit("not a parameter file this can read")
    count, first = struct.unpack_from("<i", data, 0x10)[0], struct.unpack_from("<i", data, 0x18)[0]
    heads, field_offsets, fields, values = struct.unpack_from("<4i", data, 0x1C)
    out = {}
    for i in range(count):
        at = heads + struct.unpack_from("<i", data, first + i * 4)[0]
        n, offsets = struct.unpack_from("<2i", data, at)
        name, at = text_at(data, at + 8)
        rows = out.setdefault(name or text_at(data, at)[0], [])
        for k in range(n):
            field = fields + struct.unpack_from("<i", data, field_offsets + offsets + k * 4)[0]
            value, _, kind, settings = struct.unpack_from("<2i2B", data, field)
            code, step = KINDS.get(kind, ("i", 4))
            got = [struct.unpack_from("<" + code, data, values + value + j * step) for j in range(settings)]
            rows.append((text_at(data, field + 12)[0], [v[0] if len(v) == 1 else v for v in got]))
    return out


def shown(value):
    if isinstance(value, tuple):
        return "(" + ", ".join(shown(v) for v in value) + ")"
    return f"{value:g}" if isinstance(value, float) else str(value)


def main():
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    path = f"/param/drawparam/{sys.argv[1]}.gparam.dcx"
    data = read_file(path)
    if data is None:
        raise SystemExit(f"{path} is not in the archives")
    parts = [p.lower() for p in sys.argv[2:]]
    for name, rows in groups(unpack(data)).items():
        wanted = [r for r in rows if not parts or any(p in name.lower() or p in r[0].lower() for p in parts)]
        if wanted:
            print(name)
        for field, values in wanted:
            print(f"  {field:66} {', '.join(shown(v) for v in values)}"[:200])


if __name__ == "__main__":
    main()
