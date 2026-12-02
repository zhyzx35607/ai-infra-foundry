"""Strict bounded JSON document and byte-stream parser."""

import json
import re
from dataclasses import dataclass
from pathlib import Path
from typing import Any

MAX_BYTES = 1_000_000
MAX_INSTRUCTIONS = 65_536
_VERSION = re.compile(r"3\.(10|11)\Z")


class AuditError(ValueError):
    """Invalid, unsupported, or over-limit audit input."""


@dataclass(frozen=True)
class Program:
    version: str
    code: bytes
    constants: list[Any]


def parse_document(source: str | bytes | Path) -> Program:
    if isinstance(source, Path):
        try:
            raw = source.read_bytes()
        except OSError as exc:
            raise AuditError(f"cannot read input: {exc}") from exc
    elif isinstance(source, str):
        raw = source.encode("utf-8")
    else:
        raw = source
    if len(raw) > MAX_BYTES:
        raise AuditError("input exceeds 1000000-byte limit")
    try:
        data = json.loads(raw)
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise AuditError(f"invalid JSON: {exc}") from exc
    if not isinstance(data, dict) or set(data) != {"version", "bytecode", "constants"}:
        raise AuditError("document must contain exactly version, bytecode, constants")
    version = data["version"]
    if not isinstance(version, str) or not _VERSION.fullmatch(version):
        raise AuditError("unsupported bytecode version")
    encoded = data["bytecode"]
    if not isinstance(encoded, str) or len(encoded) > MAX_INSTRUCTIONS * 2 or len(encoded) % 2:
        raise AuditError("bytecode must be an even-length hexadecimal string within limits")
    try:
        code = bytes.fromhex(encoded)
    except ValueError as exc:
        raise AuditError("bytecode contains non-hexadecimal characters") from exc
    constants = data["constants"]
    if not isinstance(constants, list) or len(constants) > MAX_INSTRUCTIONS:
        raise AuditError("constants must be a bounded array")
    return Program(version, code, constants)
