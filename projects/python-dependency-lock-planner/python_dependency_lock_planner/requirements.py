"""Requirement and environment-marker parsing for the supported PEP 508 subset."""

from __future__ import annotations

import re

from .model import Requirement, Version

NAME = re.compile(r"\s*([A-Za-z0-9][A-Za-z0-9._-]*)(?:\[([^]]+)\])?\s*(.*)\Z")
COMPARISON = re.compile(r"(===|==|!=|<=|>=|~=|<|>)\s*([A-Za-z0-9.*+!_-]+)")
MARKER = re.compile(
    r"\s*(python_version|python_full_version|extra)\s*"
    r"(==|!=|<=|>=|<|>|in|not in)\s*(['\"])([^'\"]+)\3\s*\Z"
)


def normalize_name(name: str) -> str:
    return re.sub(r"[-_.]+", "-", name).lower()


def parse_requirement(value: str, source: str = "root") -> Requirement:
    requirement, marker = (value.split(";", 1) + [None])[:2] if ";" in value else (value, None)
    match = NAME.fullmatch(requirement)
    if not match:
        raise ValueError(f"invalid requirement {value!r}")
    name, extras_text, tail = match.groups()
    specifier = tail.strip() or "*"
    if specifier.startswith("@"):  # Direct references need an artifact source.
        raise ValueError("direct URL requirements are not supported by offline metadata")
    pieces = [part.strip() for part in specifier.split(",")]
    if specifier != "*" and any(not COMPARISON.fullmatch(part) for part in pieces):
        raise ValueError(f"invalid version constraint {specifier!r}")
    for part in pieces:
        comparison = COMPARISON.fullmatch(part)
        if comparison and not comparison.group(2).endswith(".*"):
            Version.parse(comparison.group(2))
    if marker is not None and not MARKER.fullmatch(marker):
        raise ValueError(f"unsupported environment marker {marker.strip()!r}")
    extras = frozenset(
        normalize_name(item.strip()) for item in (extras_text or "").split(",") if item.strip()
    )
    return Requirement(
        normalize_name(name), specifier, extras, marker.strip() if marker else None, source
    )


def marker_applies(
    marker: str | None, python_version: str, extras: frozenset[str] = frozenset()
) -> bool:
    if marker is None:
        return True
    match = MARKER.fullmatch(marker)
    if not match:
        raise ValueError(f"unsupported environment marker {marker!r}")
    variable, operator, _, wanted = match.groups()
    if variable == "extra":
        if operator in {"in", "not in"}:
            found = wanted in extras
            return found if operator == "in" else not found
        comparisons = {
            "==": lambda extra: extra == wanted,
            "!=": lambda extra: extra != wanted,
            "<": lambda extra: extra < wanted,
            "<=": lambda extra: extra <= wanted,
            ">": lambda extra: extra > wanted,
            ">=": lambda extra: extra >= wanted,
        }
        return any(comparisons[operator](extra) for extra in extras)
    actual = (
        python_version
        if variable == "python_full_version"
        else ".".join(python_version.split(".")[:2])
    )
    if operator in {"in", "not in"}:
        found = wanted in actual
        return found if operator == "in" else not found
    left, right = Version.parse(actual), Version.parse(wanted)
    return {
        "==": left == right,
        "!=": left != right,
        "<": left < right,
        "<=": left < right or left == right,
        ">": left > right,
        ">=": left > right or left == right,
    }[operator]


def satisfies(version: Version, specifier: str) -> bool:
    if specifier in {"", "*"}:
        return True
    for piece in specifier.split(","):
        match = COMPARISON.fullmatch(piece.strip())
        if match is None:
            raise ValueError(f"invalid version constraint {specifier!r}")
        operator, value = match.groups()
        if value.endswith(".*"):
            prefix = tuple(int(part) for part in value[:-2].split("."))
            equal = version.release[: len(prefix)] == prefix
            result = equal if operator in {"==", "==="} else not equal
        else:
            wanted = Version.parse(value)
            equal = version.padded() == wanted.padded() and version.suffix == wanted.suffix
            result = {
                "==": equal,
                "===": equal,
                "!=": not equal,
                "<": version < wanted,
                "<=": version < wanted or equal,
                ">": version > wanted,
                ">=": version > wanted or equal,
                "~=": version >= wanted
                and version.release[: max(1, len(wanted.release) - 1)]
                == wanted.release[: max(1, len(wanted.release) - 1)],
            }[operator]
        if not result:
            return False
    return True
