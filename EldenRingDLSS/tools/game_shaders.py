"""Reads the game's shaders from its archives and disassembles them, without starting the game. The archives are only read.

    python tools/game_shaders.py list <bundle> [part of a name ...]    names and sizes
    python tools/game_shaders.py get <bundle> <part of a name> [...]   writes them, and their DXIL as text, to captures/gameshaders/<bundle>/

Bundles: gxposteffect (AO, TAA, tone mapping, bloom), gxrenderershader (lighting, shadow mask), GXRayTracing (ray generation, hits,
denoisers), gxshader, gxdecal, gxgui, gxflvershader, gxffxshader, grass; anything else by its path in the archives.

Needs UXM's ArchiveKeys.cs (GitHub, Nordgaren/UXM-Selective-Unpack, folder UXM) in captures/gameshaders/, dxc.exe from a Windows SDK,
and the game, whose oo2core_6_win64.dll unpacks the bundles (environment variable ER_GAME for its Game folder elsewhere than Steam's
default). An archive's index is decrypted once per game version and kept there too.
A byte search in a shader misses most names, since DXIL packs its text: search the disassembly.
"""
import base64
import ctypes
import os
import re
import struct
import subprocess
import sys
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent.parent / "captures" / "gameshaders"
GAME = Path(os.environ.get("ER_GAME", "C:/Program Files (x86)/Steam/steamapps/common/ELDEN RING/Game"))
DXC = max(Path("C:/Program Files (x86)/Windows Kits/10/bin").glob("10.*/x64/dxc.exe"), default=None)
ARCHIVES = ("Data0", "Data1", "Data2", "Data3")


def rsa_key(archive):
    keys = HERE / "ArchiveKeys.cs"
    if not keys.exists():
        raise SystemExit(f"{keys} is missing: see the top of this file")
    text = keys.read_text(encoding="utf-8-sig")
    text = text[text.index("EldenRingKeys"):text.index("ArmoredCore6Keys")]
    found = re.search(rf'\["{archive}"\]\s*=\s*@"-----BEGIN RSA PUBLIC KEY-----(.*?)-----END', text, re.S)
    der = base64.b64decode("".join(found.group(1).split()))

    def item(at):  # a DER element: where its content starts, and its size
        size, at = der[at + 1], at + 2
        if size & 0x80:
            count = size & 0x7F
            size, at = int.from_bytes(der[at:at + count], "big"), at + count
        return at, size

    at, size = item(item(0)[0])
    modulus = int.from_bytes(der[at:at + size], "big")
    at, size = item(at + size)
    return modulus, int.from_bytes(der[at:at + size], "big")


def index_of(archive):
    source = GAME / f"{archive}.bhd"
    kept = HERE / f"{archive}.{source.stat().st_size}.{int(source.stat().st_mtime)}.index"
    if kept.exists():
        return kept.read_bytes()
    modulus, exponent = rsa_key(archive)
    size = (modulus.bit_length() + 7) // 8
    data = source.read_bytes()
    plain = b"".join(pow(int.from_bytes(data[i:i + size], "big"), exponent, modulus).to_bytes(size, "big")[1:]
                     for i in range(0, len(data), size))
    if plain[:4] != b"BHD5":
        raise SystemExit(f"{archive}: the index did not decrypt (it starts with {plain[:8]!r})")
    kept.write_bytes(plain)
    return plain


def path_hash(path):
    value = 0
    for ch in path.lower():
        value = (value * 0x85 + ord(ch)) & 0xFFFFFFFFFFFFFFFF
    return value


def aes_ecb(key, data):
    bcrypt = ctypes.WinDLL("bcrypt")
    algorithm, handle, done = ctypes.c_void_p(), ctypes.c_void_p(), ctypes.c_ulong()
    mode = "ChainingModeECB\0".encode("utf-16-le")
    out = ctypes.create_string_buffer(len(data))
    for status in (bcrypt.BCryptOpenAlgorithmProvider(ctypes.byref(algorithm), ctypes.c_wchar_p("AES"), None, 0),
                   bcrypt.BCryptSetProperty(algorithm, ctypes.c_wchar_p("ChainingMode"), mode, len(mode), 0),
                   bcrypt.BCryptGenerateSymmetricKey(algorithm, ctypes.byref(handle), None, 0, key, len(key), 0),
                   bcrypt.BCryptDecrypt(handle, data, len(data), None, None, 0, out, len(data), ctypes.byref(done), 0)):
        if status:
            raise SystemExit(f"AES failed: {status & 0xFFFFFFFF:#x}")
    return out.raw


def read_file(path):
    """A file of the game by its path in the archives, still compressed, or None. BHD5 index, 64-bit name hashes, 40-byte entries."""
    wanted = path_hash(path)
    for archive in ARCHIVES:
        index = index_of(archive)
        buckets, at = struct.unpack_from("<ii", index, 16)
        for bucket in range(buckets):
            count, first = struct.unpack_from("<ii", index, at + bucket * 8)
            for i in range(count):
                name, padded, size, offset, _, aes = struct.unpack_from("<Qiiqqq", index, first + i * 40)
                if name != wanted:
                    continue
                with open(GAME / f"{archive}.bdt", "rb") as f:
                    f.seek(offset)
                    data = bytearray(f.read(padded))
                if aes:
                    key, ranges = index[aes:aes + 16], struct.unpack_from("<i", index, aes + 16)[0]
                    for r in range(ranges):
                        start, end = struct.unpack_from("<qq", index, aes + 20 + r * 16)
                        if 0 <= start < end:
                            data[start:end] = aes_ecb(key, bytes(data[start:end]))
                return bytes(data[:size or padded])
    return None


def unpack(data):
    if data[:4] != b"DCX\0":
        return data
    raw, packed = struct.unpack_from(">ii", data, 0x1C)
    kind, body = data[0x28:0x2C], data[0x4C:0x4C + packed]
    if kind == b"DFLT":
        return zlib.decompress(body)
    if kind != b"KRAK":
        raise SystemExit(f"compression {kind!r} is not supported")
    decompress = ctypes.WinDLL(str(GAME / "oo2core_6_win64.dll")).OodleLZ_Decompress
    decompress.restype = ctypes.c_longlong
    decompress.argtypes = [ctypes.c_char_p, ctypes.c_longlong, ctypes.c_void_p, ctypes.c_longlong, ctypes.c_int, ctypes.c_int,
                           ctypes.c_int, ctypes.c_void_p, ctypes.c_size_t, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p,
                           ctypes.c_size_t, ctypes.c_int]
    out = ctypes.create_string_buffer(raw)
    if decompress(body, packed, out, raw, 1, 0, 0, None, 0, None, None, None, 0, 3) != raw:
        raise SystemExit("Oodle could not unpack it")
    return out.raw


def entries(bundle):
    """The files of a BND4 bundle: (name, content)."""
    if bundle[:4] != b"BND4":
        raise SystemExit(f"not a bundle: {bundle[:8]!r}")
    count, size, wide = *struct.unpack_from("<i", bundle, 0x0C), *struct.unpack_from("<q", bundle, 0x20), bundle[0x30]
    for i in range(count):
        at = 0x40 + i * size
        packed = struct.unpack_from("<q", bundle, at + 8)[0]
        offset, tail = (*struct.unpack_from("<q", bundle, at + 24), at + 32) if size >= 40 else (*struct.unpack_from("<I", bundle, at + 24), at + 28)
        start = struct.unpack_from("<i", bundle, tail + 4)[0]
        end = start
        while bundle[end:end + (2 if wide else 1)].strip(b"\0"):
            end += 2 if wide else 1
        name = bundle[start:end].decode("utf-16-le" if wide else "shift-jis")
        yield re.split(r"[/\\]", name)[-1], bundle[offset:offset + packed]


def shaders(name):
    path = name if name.startswith("/") else f"/shader/{name}.shaderbnd.dcx"
    data = read_file(path)
    if data is None:
        raise SystemExit(f"{path} is not in the archives")
    return list(entries(unpack(data)))


def main():
    if len(sys.argv) < 3 or sys.argv[1] not in ("list", "get"):
        raise SystemExit(__doc__)
    command, name, parts = sys.argv[1], sys.argv[2], [p.lower() for p in sys.argv[3:]]
    if command == "get" and not parts:
        raise SystemExit("get needs a part of a name")
    wanted = [(n, d) for n, d in shaders(name) if not parts or any(p in n.lower() for p in parts)]
    if command == "list":
        for n, d in wanted:
            print(f"{len(d):8} {n}")
        return
    if DXC is None:
        raise SystemExit("no Windows SDK with dxc.exe")
    out = HERE / re.split(r"[/\\]", name)[-1]
    out.mkdir(parents=True, exist_ok=True)
    for n, d in wanted:
        target = out / re.sub(r'[\[\]<>:"|?* ]', "_", n)
        target.write_bytes(d)
        text = subprocess.run([str(DXC), "-dumpbin", str(target)], capture_output=True, text=True)
        target.with_name(target.name + ".txt").write_text(text.stdout or text.stderr, encoding="utf-8")
        print(f"{len(d):8} {target.relative_to(HERE.parent.parent)}.txt, {len(text.stdout.splitlines())} lines")


if __name__ == "__main__":
    main()
