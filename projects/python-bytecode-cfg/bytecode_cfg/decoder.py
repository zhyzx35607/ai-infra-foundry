"""Version-aware normalization of CPython code objects and bytecode."""

from __future__ import annotations

import dis
import sys
from dataclasses import dataclass
from types import CodeType

_JUMP_OPCODES = set(getattr(dis, "hasjabs", ())) | set(getattr(dis, "hasjrel", ()))

@dataclass(frozen=True, slots=True)
class Instruction:
    """A normalized bytecode instruction indexed by its byte offset."""

    offset: int
    opname: str
    arg: int | None
    argrepr: str
    starts_line: int | None
    is_jump_target: bool
    jump_target: int | None


@dataclass(frozen=True, slots=True)
class ExceptionEntry:
    """A protected bytecode range from the interpreter exception table."""

    start: int
    end: int
    target: int
    depth: int
    lasti: bool


@dataclass(frozen=True, slots=True)
class DecodedCode:
    """Instructions and interpreter metadata for one code object."""

    name: str
    qualname: str
    filename: str
    firstlineno: int
    python_version: str
    implementation: str
    supported: bool
    support_reason: str | None
    instructions: tuple[Instruction, ...]
    exception_entries: tuple[ExceptionEntry, ...]
    unsupported_opcodes: tuple[str, ...]


def _stable_constant_repr(value: object) -> str:
    if isinstance(value, CodeType):
        qualname = getattr(value, "co_qualname", value.co_name)
        return f"<code object {qualname} at {value.co_filename!r}, line {value.co_firstlineno}>"
    if isinstance(value, frozenset):
        if not value:
            return "frozenset()"
        members = sorted(_stable_constant_repr(item) for item in value)
        return f"frozenset({{{', '.join(members)}}})"
    if isinstance(value, tuple):
        members = [_stable_constant_repr(item) for item in value]
        if len(members) == 1:
            return f"({members[0]},)"
        return f"({', '.join(members)})"
    return repr(value)


def decode_code(code: CodeType) -> DecodedCode:
    """Decode *code* using this runtime's opcode tables without executing it.

    The standard library's ``dis`` module defines the opcode encoding for the
    active interpreter. This function records that interpreter explicitly so
    callers do not mistake offsets from one Python version for another.
    """

    version = sys.version_info
    implementation = sys.implementation.name
    supported = implementation == "cpython" and version.major == 3 and version.minor >= 11
    if supported:
        support_reason = None
    elif implementation != "cpython":
        support_reason = f"unsupported Python implementation: {implementation}"
    else:
        support_reason = f"unsupported Python version: {version.major}.{version.minor}"

    normalized_instructions: list[Instruction] = []
    for item in dis.get_instructions(code):
        argrepr = item.argrepr
        if item.opname == "LOAD_CONST":
            argrepr = _stable_constant_repr(item.argval)
        normalized_instructions.append(
            Instruction(
                offset=item.offset,
                opname=item.opname,
                arg=item.arg,
                argrepr=argrepr,
                starts_line=item.starts_line,
                is_jump_target=item.is_jump_target,
                jump_target=(
                    item.argval
                    if item.opcode in _JUMP_OPCODES and isinstance(item.argval, int)
                    else None
                ),
            )
        )
    instructions = tuple(normalized_instructions)

    bytecode = dis.Bytecode(code)
    exception_entries = tuple(
        ExceptionEntry(
            start=entry.start,
            end=entry.end,
            target=entry.target,
            depth=entry.depth,
            lasti=entry.lasti,
        )
        for entry in getattr(bytecode, "exception_entries", ())
    )

    unsupported_opcodes = tuple(
        dict.fromkeys(
            instruction.opname
            for instruction in instructions
            if instruction.opname.startswith("<") and instruction.opname.endswith(">")
        )
    )

    return DecodedCode(
        name=code.co_name,
        qualname=getattr(code, "co_qualname", code.co_name),
        filename=code.co_filename,
        firstlineno=code.co_firstlineno,
        python_version=f"{version.major}.{version.minor}.{version.micro}",
        implementation=implementation,
        supported=supported,
        support_reason=support_reason,
        instructions=instructions,
        exception_entries=exception_entries,
        unsupported_opcodes=unsupported_opcodes,
    )
