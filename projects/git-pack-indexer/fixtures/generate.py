#!/usr/bin/env python3
"""Generate tiny self-contained Git pack fixtures (hashlib/zlib only)."""
import hashlib
import pathlib
import struct
import zlib

HERE = pathlib.Path(__file__).resolve().parent


def entry(kind, data, base_offset=None):
    size = len(data)
    out = bytearray([(kind << 4) | (size & 15) | (128 if size >> 4 else 0)])
    size >>= 4
    while size:
        b = size & 127
        size >>= 7
        out.append(b | (128 if size else 0))
    if base_offset is not None:
        # The second entry starts after the 12-byte header and first object.
        distance = len(entry(3, b"bounded pack fixture"))
        out.append(distance)
    return bytes(out) + zlib.compress(data)


def pack(entries):
    data = b"PACK" + struct.pack(">II", 2, len(entries)) + b"".join(entries)
    return data + hashlib.sha1(data).digest()


base = b"bounded pack fixture"
# Delta: copy all base bytes, yielding the same content.
delta = bytes([len(base), len(base), 0x90, len(base)])
valid = pack([entry(3, base), entry(6, delta, 1)])
(HERE / "valid-ofs-delta.pack").write_bytes(valid)
bad = bytearray(valid)
bad[-1] ^= 1
(HERE / "bad-checksum.pack").write_bytes(bad)
# Correct pack checksum, but configured max object size can reject the fixture.
(HERE / "oversize-object.pack").write_bytes(pack([entry(3, b"x" * 257)]))
