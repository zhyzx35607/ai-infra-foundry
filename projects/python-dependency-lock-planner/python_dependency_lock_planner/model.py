"""Typed input and output models for offline package resolution."""

from __future__ import annotations

from dataclasses import dataclass, field
from functools import total_ordering


@total_ordering
@dataclass(frozen=True)
class Version:
    release: tuple[int, ...]
    suffix: tuple[int, str] | None = None

    @classmethod
    def parse(cls, value: str) -> Version:
        import re

        match = re.fullmatch(
            r"(\d+(?:\.\d+)*)(?:(a|b|rc|\.post|\.dev)(\d+))?", value, re.IGNORECASE
        )
        if not match:
            raise ValueError(f"unsupported version {value!r}")
        suffix = (int(match.group(3)), match.group(2).lower()) if match.group(2) else None
        return cls(tuple(int(part) for part in match.group(1).split(".")), suffix)

    def padded(self, size: int = 8) -> tuple[int, ...]:
        return self.release + (0,) * max(0, size - len(self.release))

    def _key(self) -> tuple[tuple[int, ...], int, int]:
        if self.suffix is None:
            return self.padded(), 3, 0
        number, label = self.suffix
        rank = {".dev": -2, "a": -1, "b": 0, "rc": 1, ".post": 4}[label]
        return self.padded(), rank, number

    def __lt__(self, other: object) -> bool:
        if not isinstance(other, Version):
            return NotImplemented
        return self._key() < other._key()


@dataclass(frozen=True)
class Requirement:
    name: str
    specifier: str = "*"
    extras: frozenset[str] = frozenset()
    marker: str | None = None
    source: str = "root"


@dataclass(frozen=True)
class Release:
    version: Version
    version_text: str
    dependencies: tuple[Requirement, ...] = ()
    requires_python: str = "*"


@dataclass(frozen=True)
class Package:
    name: str
    releases: tuple[Release, ...]


@dataclass(frozen=True)
class PackageMetadata:
    packages: dict[str, Package]


@dataclass
class SearchBudget:
    limit: int
    attempts: int = 0
    exhausted: bool = False


@dataclass
class SearchState:
    selected: dict[str, Release] = field(default_factory=dict)
    constraints: dict[str, list[Requirement]] = field(default_factory=dict)
