#!/usr/bin/env python3
"""Repeatable end-to-end resolver benchmark; run after cargo build --release."""
import pathlib
import subprocess
import tempfile
import time
import zlib
import struct
import hashlib

ROOT = pathlib.Path(__file__).resolve().parents[1]
BIN = pathlib.Path(__import__("os").environ.get("GIT_PACK_INDEXER_BIN", ROOT / "target" / "release" / "git-pack-indexer"))


def packed(n=2000):
    base = (b"delta-heavy benchmark payload\n" * 1024)[:32768]
    entries = []
    def add(kind, data, ofs=None):
        sz = len(data); h = bytearray([(kind << 4) | (sz & 15) | (128 if sz >> 4 else 0)]); sz >>= 4
        while sz:
            b = sz & 127; sz >>= 7; h.append(b | (128 if sz else 0))
        if ofs is not None: h.extend(ofs)
        entries.append(bytes(h) + zlib.compress(data, 1))
    base = b"payload" * 32
    entries = []
    add(3, base)
    def varint(value):
        out = bytearray()
        while value >= 128:
            out.append((value & 127) | 128); value >>= 7
        out.append(value)
        return bytes(out)
    def ofs_distance(value):
        out = [value & 127]
        value >>= 7
        while value:
            value -= 1
            out.append(128 | (value & 127))
            value >>= 7
        return bytes(reversed(out))
    delta = varint(len(base)) + varint(len(base)) + bytes([0xF0, len(base), 0, 0])
    # Every delta points back to the base object at offset 12.
    for _ in range(n - 1):
        distance = sum(map(len, entries))
        add(6, delta, ofs_distance(distance))
    body = b"PACK" + struct.pack(">II", 2, n) + b"".join(entries)
    return body + hashlib.sha1(body).digest()


if __name__ == "__main__":
    data = packed()
    with tempfile.NamedTemporaryFile() as f:
        f.write(data); f.flush()
        start = time.perf_counter()
        runs = 5
        for _ in range(runs): subprocess.run([str(BIN), "inspect-pack", f.name, "--json"], check=True, stdout=subprocess.DEVNULL)
        elapsed = time.perf_counter() - start
    print(f"objects={2000} bytes={len(data)} runs={runs} total_seconds={elapsed:.6f} per_run_seconds={elapsed/runs:.6f}")
