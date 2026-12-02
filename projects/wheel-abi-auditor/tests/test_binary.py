from __future__ import annotations

import struct

import pytest

from wheel_abi_auditor.binary import BinaryFormatError, inspect_binary


def elf64() -> bytes:
    ident = b"\x7fELF" + bytes([2, 1, 1]) + bytes(9)
    header = struct.pack("<HHIQQQIHHHHHH", 3, 62, 1, 0, 64, 0, 0, 64, 56, 0, 0, 0, 0)
    return ident + header


def macho64() -> bytes:
    return struct.pack(">IiiIIIII", 0xFEEDFACF, 0x01000007, 3, 2, 0, 0, 0, 0)


def pe64() -> bytes:
    data = bytearray(200)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 0x3C, 64)
    data[64:68] = b"PE\0\0"
    struct.pack_into("<HHIIIHH", data, 68, 0x8664, 0, 0, 0, 0, 112, 0)
    struct.pack_into("<H", data, 88, 0x20B)
    return bytes(data)


@pytest.mark.parametrize(
    ("data", "format_name", "architecture"),
    [(elf64(), "ELF", "x86_64"), (macho64(), "Mach-O", "x86_64"), (pe64(), "PE", "x86_64")],
)
def test_supported_native_headers_are_identified_without_loading(data, format_name, architecture):
    info = inspect_binary(data)
    assert (info.format, info.architecture, info.dependencies) == (format_name, architecture, ())


@pytest.mark.parametrize("data", [b"\x7fELF", b"\xfe\xed\xfa\xcf", b"MZ"])
def test_truncated_native_headers_fail_closed(data):
    with pytest.raises(BinaryFormatError):
        inspect_binary(data)
