#!/usr/bin/env python3
"""Generate tiny, non-executable ELF metadata fixtures for CLI smoke tests."""

import argparse
import struct
from pathlib import Path


BASE = 0x400000
DYNAMIC_OFFSET = 0x100


def make_elf(path, needed=(), runpath=None, rpath=None, soname=None):
    strings = bytearray(b"\0")
    offsets = {}
    for value in [*needed, *[v for v in (runpath, rpath, soname) if v is not None]]:
        if value not in offsets:
            offsets[value] = len(strings)
            strings.extend(value.encode("utf-8") + b"\0")

    entries = [(1, offsets[value]) for value in needed]
    entries.append((5, 0))
    entries.append((10, len(strings)))
    if soname is not None:
        entries.append((14, offsets[soname]))
    if rpath is not None:
        entries.append((15, offsets[rpath]))
    if runpath is not None:
        entries.append((29, offsets[runpath]))
    entries.append((0, 0))

    dynamic_size = len(entries) * 16
    string_offset = DYNAMIC_OFFSET + dynamic_size
    # The string-table virtual address depends on the final dynamic table size.
    for index, (tag, value) in enumerate(entries):
        if tag == 5:
            entries[index] = (tag, BASE + string_offset)
    dynamic = b"".join(struct.pack("<qQ", tag, value) for tag, value in entries)
    image = bytearray(string_offset + len(strings))
    ident = bytearray(16)
    ident[:4] = b"\x7fELF"
    ident[4:7] = bytes((2, 1, 1))  # ELF64, little-endian, current version.
    image[:64] = struct.pack(
        "<16sHHIQQQIHHHHHH",
        bytes(ident), 3, 62, 1, 0, 64, 0, 0, 64, 56, 2, 64, 0, 0,
    )
    image[64:120] = struct.pack(
        "<IIQQQQQQ", 1, 5, 0, BASE, BASE, len(image), len(image), 0x1000,
    )
    image[120:176] = struct.pack(
        "<IIQQQQQQ", 2, 4, DYNAMIC_OFFSET, BASE + DYNAMIC_OFFSET,
        BASE + DYNAMIC_OFFSET, dynamic_size, dynamic_size, 8,
    )
    image[DYNAMIC_OFFSET:DYNAMIC_OFFSET + dynamic_size] = dynamic
    image[string_offset:] = strings
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(image)


def generate_tree(root):
    make_elf(root / "bin/app", ["libalpha.so", "libambiguous.so", "libmissing.so", "libsystem.so"], runpath="$ORIGIN/../lib")
    make_elf(root / "bin/rpath-app", ["libpreferred.so"], rpath="$ORIGIN/../rpath")
    make_elf(root / "bin/rpath-chain", ["libmiddle.so"], rpath="$ORIGIN/../rpath-chain")
    make_elf(root / "bin/runpath-chain", ["libmiddle-run.so"], runpath="$ORIGIN/../runpath-chain")
    make_elf(root / "lib/libalpha.so", ["libbeta.so"], runpath="$ORIGIN", soname="libalpha.so")
    make_elf(root / "lib/libbeta.so", ["libalpha.so"], runpath="$ORIGIN", soname="libbeta.so")
    make_elf(root / "env-a/libambiguous.so", soname="libambiguous.so")
    make_elf(root / "env-b/libambiguous.so", soname="libambiguous.so")
    make_elf(root / "env-a/libpreferred.so", soname="libpreferred.so")
    make_elf(root / "rpath/libpreferred.so", soname="libpreferred.so")
    make_elf(root / "rpath-chain/libmiddle.so", ["libleaf.so"], runpath="$ORIGIN/empty")
    make_elf(root / "rpath-chain/libleaf.so", soname="libleaf.so")
    make_elf(root / "runpath-chain/libmiddle-run.so", ["libleaf-run.so"])
    make_elf(root / "runpath-chain/libleaf-run.so", soname="libleaf-run.so")
    make_elf(root / "system/libsystem.so", soname="libsystem.so")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("destination", type=Path)
    generate_tree(parser.parse_args().destination)


if __name__ == "__main__":
    main()
