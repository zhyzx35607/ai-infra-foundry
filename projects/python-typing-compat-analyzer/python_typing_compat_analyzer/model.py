"""Data model shared by extraction, comparison, and reporting."""

from __future__ import annotations

from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any


@dataclass(frozen=True)
class SourceRange:
    path: str
    line: int
    column: int
    end_line: int
    end_column: int


@dataclass
class Parameter:
    name: str
    kind: str
    annotation: str | None
    has_default: bool
    source: SourceRange


@dataclass
class Symbol:
    name: str
    kind: str
    parameters: dict[str, Parameter] = field(default_factory=dict)
    returns: str | None = None
    source: SourceRange | None = None
    annotation_source: SourceRange | None = None


@dataclass
class Finding:
    category: str
    impact: str
    symbol: str
    message: str
    before: str | None = None
    after: str | None = None
    source: SourceRange | None = None

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)


@dataclass
class Snapshot:
    root: Path
    symbols: dict[str, Symbol]
    uncertainties: list[Finding]

