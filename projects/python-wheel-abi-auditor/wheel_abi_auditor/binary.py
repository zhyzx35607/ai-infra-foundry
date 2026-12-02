"""Bounded ELF/PE header and dependency parsing; never loads inspected code."""

from __future__ import annotations

import struct
from dataclasses import dataclass


class BinaryFormatError(ValueError):
    """Malformed or unsupported native object."""


@dataclass(frozen=True)
class BinaryInfo:
    format: str
    architecture: str
    dependencies: tuple[str, ...]


def _unpack(data: bytes, fmt: str, offset: int) -> tuple[int, ...]:
    size = struct.calcsize(fmt)
    if offset < 0 or offset + size > len(data):
        raise BinaryFormatError("truncated binary structure")
    return struct.unpack_from(fmt, data, offset)


def inspect_binary(data: bytes) -> BinaryInfo:
    if data.startswith(b"\x7fELF"):
        return _inspect_elf(data)
    if data.startswith(b"MZ"):
        return _inspect_pe(data)
    if data[:4] in {
        b"\xfe\xed\xfa\xce",
        b"\xce\xfa\xed\xfe",
        b"\xfe\xed\xfa\xcf",
        b"\xcf\xfa\xed\xfe",
    }:
        return _inspect_macho(data)
    raise BinaryFormatError("unsupported native object format")


def _inspect_macho(data: bytes) -> BinaryInfo:
    """Inspect a thin Mach-O header and bounded dylib load commands."""
    layouts = {
        b"\xfe\xed\xfa\xce": (">", False),
        b"\xce\xfa\xed\xfe": ("<", False),
        b"\xfe\xed\xfa\xcf": (">", True),
        b"\xcf\xfa\xed\xfe": ("<", True),
    }
    layout = layouts.get(data[:4])
    if layout is None:
        raise BinaryFormatError("unsupported Mach-O byte order")
    endian, is64 = layout
    header_size = 32 if is64 else 28
    if len(data) < header_size:
        raise BinaryFormatError("truncated Mach-O header")
    cpu = _unpack(data, endian + "I", 4)[0]
    ncmds, sizeofcmds = _unpack(data, endian + "II", 16)
    if ncmds > 65536 or sizeofcmds > len(data) - header_size:
        raise BinaryFormatError("invalid Mach-O load command table")
    arch = {
        7: "x86",
        0x01000007: "x86_64",
        12: "arm",
        0x0100000C: "aarch64",
        18: "powerpc",
        0x01000012: "powerpc64",
    }.get(cpu, f"cpu-{cpu}")
    command_end = header_size + sizeofcmds
    pos = header_size
    dependencies: list[str] = []
    dylib_commands = {0xC, 0x18, 0x8000001F, 0x80000023}
    for _ in range(ncmds):
        if pos + 8 > command_end:
            raise BinaryFormatError("truncated Mach-O load command")
        command, command_size = _unpack(data, endian + "II", pos)
        if command_size < 8 or command_size > command_end - pos:
            raise BinaryFormatError("invalid Mach-O load command size")
        if command in dylib_commands:
            name_offset = _unpack(data, endian + "I", pos + 8)[0] if command_size >= 12 else 0
            if name_offset < 12 or name_offset >= command_size:
                raise BinaryFormatError("invalid Mach-O dylib name offset")
            start, end = pos + name_offset, pos + command_size
            stop = data.find(b"\0", start, end)
            if stop < 0:
                raise BinaryFormatError("unterminated Mach-O dylib name")
            dependencies.append(data[start:stop].decode("utf-8", "replace"))
        pos += command_size
    return BinaryInfo("Mach-O", arch, tuple(sorted(set(dependencies))))


def _inspect_elf(data: bytes) -> BinaryInfo:
    if len(data) < 16 or data[4] not in (1, 2) or data[5] not in (1, 2):
        raise BinaryFormatError("invalid ELF identification")
    is64, endian = data[4] == 2, "<" if data[5] == 1 else ">"
    hdr_fmt = endian + ("HHIQQQIHHHHHH" if is64 else "HHIIIIIHHHHHH")
    fields = _unpack(data, hdr_fmt, 16)
    machine, phoff, phentsize, phnum = fields[1], fields[4], fields[8], fields[9]
    arch = {3: "x86", 40: "arm", 62: "x86_64", 183: "aarch64", 243: "riscv"}.get(
        machine, f"machine-{machine}"
    )
    expected_ph = 56 if is64 else 32
    if phnum > 4096 or phentsize < expected_ph or phoff + phentsize * phnum > len(data):
        raise BinaryFormatError("invalid ELF program header table")
    segments: list[tuple[int, int, int, int]] = []
    dyn: tuple[int, int] | None = None
    for idx in range(phnum):
        off = phoff + idx * phentsize
        if is64:
            p_type, _, p_offset, p_vaddr, _, p_filesz, _, _ = _unpack(
                data, endian + "IIQQQQQQ", off
            )
        else:
            p_type, p_offset, p_vaddr, _, p_filesz, _, _, _ = _unpack(
                data, endian + "IIIIIIII", off
            )
        if p_offset + p_filesz > len(data):
            raise BinaryFormatError("ELF segment exceeds file bounds")
        if p_type == 1:
            segments.append((p_vaddr, p_vaddr + p_filesz, p_offset, p_filesz))
        elif p_type == 2:
            dyn = (p_offset, p_filesz)
    deps: list[str] = []
    if dyn:
        ent_fmt = endian + ("qQ" if is64 else "iI")
        ent_size = struct.calcsize(ent_fmt)
        strtab = strsz = None
        needed: list[int] = []
        for pos in range(dyn[0], dyn[0] + dyn[1] - ent_size + 1, ent_size):
            tag, val = _unpack(data, ent_fmt, pos)
            if tag == 0:
                break
            if tag == 1:
                needed.append(val)
            elif tag == 5:
                strtab = val
            elif tag == 10:
                strsz = val
        if needed:
            if strtab is None or strsz is None:
                raise BinaryFormatError("ELF dependencies lack a bounded string table")
            str_off = None
            for start, end, file_off, _ in segments:
                if start <= strtab < end:
                    str_off = file_off + strtab - start
                    break
            if str_off is None or str_off + strsz > len(data):
                raise BinaryFormatError("ELF dynamic string table is out of bounds")
            table = data[str_off : str_off + strsz]
            for name_off in needed:
                if name_off >= len(table):
                    raise BinaryFormatError("ELF dependency name is out of bounds")
                stop = table.find(b"\0", name_off)
                if stop < 0:
                    raise BinaryFormatError("unterminated ELF dependency name")
                deps.append(table[name_off:stop].decode("utf-8", "replace"))
    return BinaryInfo("ELF", arch, tuple(sorted(set(deps))))


def _inspect_pe(data: bytes) -> BinaryInfo:
    if len(data) < 64:
        raise BinaryFormatError("truncated DOS header")
    peoff = _unpack(data, "<I", 0x3C)[0]
    if peoff + 24 > len(data) or data[peoff : peoff + 4] != b"PE\0\0":
        raise BinaryFormatError("invalid PE signature or header")
    machine, sections, _, _, _, opt_size, _ = _unpack(data, "<HHIIIHH", peoff + 4)
    if sections > 4096:
        raise BinaryFormatError("unreasonable PE section count")
    opt = peoff + 24
    magic = _unpack(data, "<H", opt)[0]
    if magic not in (0x10B, 0x20B) or opt + opt_size > len(data):
        raise BinaryFormatError("invalid PE optional header")
    is64 = magic == 0x20B
    arch = {0x14C: "x86", 0x8664: "x86_64", 0x1C0: "arm", 0xAA64: "aarch64"}.get(
        machine, f"machine-{machine}"
    )
    dd_off = opt + (112 if is64 else 96)
    import_rva = import_size = 0
    if dd_off + 16 <= opt + opt_size:
        import_rva, import_size = _unpack(data, "<II", dd_off + 8)
    sec_off = opt + opt_size
    sec: list[tuple[int, int, int, int]] = []
    for idx in range(sections):
        p = sec_off + idx * 40
        if p + 40 > len(data):
            raise BinaryFormatError("truncated PE section table")
        _, vsize, va, rawsize, rawptr = _unpack(data, "<8sIIII", p)
        if rawptr + rawsize > len(data):
            raise BinaryFormatError("PE section exceeds file bounds")
        sec.append((va, max(vsize, rawsize), rawptr, rawsize))

    def rva_offset(rva: int) -> int:
        for va, size, rawptr, rawsize in sec:
            if va <= rva < va + size and rva - va < rawsize:
                return rawptr + rva - va
        raise BinaryFormatError("PE RVA is not backed by file data")

    deps: list[str] = []
    if import_rva and import_size:
        pos = rva_offset(import_rva)
        end = min(len(data), pos + import_size)
        while pos + 20 <= end:
            descriptor = _unpack(data, "<IIIII", pos)
            if not any(descriptor):
                break
            name_off = rva_offset(descriptor[3])
            stop = data.find(b"\0", name_off, len(data))
            if stop < 0:
                raise BinaryFormatError("unterminated PE import name")
            deps.append(data[name_off:stop].decode("ascii", "replace"))
            pos += 20
        else:
            raise BinaryFormatError("unterminated PE import directory")
    return BinaryInfo("PE", arch, tuple(sorted(set(deps))))
