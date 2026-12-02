"""Normalized, framework-independent migration records."""

from __future__ import annotations

from dataclasses import dataclass


@dataclass(frozen=True)
class Operation:
    kind: str
    line: int
    evidence: str
    destructive: bool
    irreversible: bool


@dataclass(frozen=True)
class Migration:
    identifier: str
    parents: tuple[str, ...]
    file: str
    line: int
    operations: tuple[Operation, ...]


@dataclass(frozen=True)
class Diagnostic:
    code: str
    message: str
    file: str
    line: int
    severity: str = "error"

    def as_dict(self) -> dict[str, object]:
        return {"code": self.code, "message": self.message, "severity": self.severity,
                "location": {"file": self.file, "line": self.line}}
