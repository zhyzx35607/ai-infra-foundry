"""Normalized dependency records shared by parsers and analysis."""

from __future__ import annotations

import re
from dataclasses import dataclass


def normalize_name(name: str) -> str:
    return re.sub(r"[-_.]+", "-", name).lower()


@dataclass(frozen=True)
class Requirement:
    name: str
    specifier: str = ""
    extras: tuple[str, ...] = ()
    marker: str = ""
    source: str = ""
    group: str = "runtime"
    direct: bool = True


@dataclass(frozen=True)
class LockedPackage:
    name: str
    version: str
    dependencies: tuple[Requirement, ...] = ()
    extras: tuple[str, ...] = ()
    source: str = ""
    marker: str = ""


@dataclass(frozen=True)
class ParseIssue:
    code: str
    message: str
    source: str
