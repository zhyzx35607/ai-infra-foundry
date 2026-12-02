"""Data models shared by extraction and compatibility analysis."""

from __future__ import annotations

from dataclasses import asdict, dataclass
from typing import Any


@dataclass(frozen=True)
class Parameter:
    name: str
    kind: str
    annotation: str | None
    default: str | None


@dataclass(frozen=True)
class Location:
    file: str
    line: int


@dataclass(frozen=True)
class Symbol:
    name: str
    kind: str
    parameters: tuple[Parameter, ...] = ()
    returns: str | None = None
    location: Location | None = None
    overloads: tuple[str, ...] = ()
    alias: str | None = None


@dataclass(frozen=True)
class Finding:
    symbol: str
    change: str
    severity: str
    message: str
    file: str | None = None
    line: int | None = None

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)
