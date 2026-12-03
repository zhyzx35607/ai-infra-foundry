"""SQLite database and WAL binary format constants and primitives."""

from __future__ import annotations

import struct

DATABASE_MAGIC = b"SQLite format 3\x00"
WAL_MAGIC_LITTLE_CHECKSUM = 0x377F0682
WAL_MAGIC_BIG_CHECKSUM = 0x377F0683
WAL_VERSION = 3_007_000
WAL_HEADER_SIZE = 32
WAL_FRAME_HEADER_SIZE = 24
MIN_PAGE_SIZE = 512
MAX_PAGE_SIZE = 65_536


class FormatError(ValueError):
    """A database or WAL header is not a supported SQLite format."""


def checksum_words(data: bytes, seed: tuple[int, int], byteorder: str) -> tuple[int, int]:
    """Return SQLite's rolling checksum for a multiple-of-eight byte string."""
    if len(data) % 8:
        raise ValueError("SQLite checksum input must be a multiple of eight bytes")
    first, second = seed
    unpack = struct.Struct("<II" if byteorder == "little" else ">II").unpack_from
    for offset in range(0, len(data), 8):
        word1, word2 = unpack(data, offset)
        first = (first + word1 + second) & 0xFFFFFFFF
        second = (second + word2 + first) & 0xFFFFFFFF
    return first, second


def parse_page_size(encoded: int) -> int:
    page_size = 65_536 if encoded == 1 else encoded
    if page_size < MIN_PAGE_SIZE or page_size > MAX_PAGE_SIZE or page_size & (page_size - 1):
        raise FormatError(f"invalid SQLite page size: {encoded}")
    return page_size


def split_checksum(data: bytes) -> tuple[int, int]:
    return struct.unpack(">II", data)


def pack_checksum(value: tuple[int, int]) -> bytes:
    return struct.pack(">II", *value)
