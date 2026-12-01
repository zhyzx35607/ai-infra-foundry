"""Constraint intersection and lock metadata checks."""

from __future__ import annotations

import json
from collections import defaultdict
from pathlib import Path
from typing import Any

from packaging.markers import Marker, default_environment
from packaging.specifiers import SpecifierSet
from packaging.version import InvalidVersion, Version

from .parser import Dependency, Diagnostic, parse_constraints, parse_project


def _active(dependency: Dependency, environment: dict[str, str]) -> bool:
    return not dependency.marker or Marker(dependency.marker).evaluate(environment)


def _candidates(specifiers: list[str]) -> list[Version]:
    """Sample exact PEP 440 boundaries and adjacent releases for satisfiability."""
    candidates = [Version(v) for v in ("0", "1", "2", "10", "999999")]
    for text in specifiers:
        for item in SpecifierSet(text):
            raw = item.version
            wildcard = raw.endswith(".*")
            if wildcard:
                raw = raw[:-2]
            try:
                version = Version(raw)
            except InvalidVersion:
                continue
            candidates.extend((version, Version(f"{version.major}.{version.minor}.{version.micro + 1}")))
            if version.release:
                candidates.extend((Version(f"{version}.post1"), Version(f"{version}.dev1")))
            if wildcard:
                candidates.extend((Version(f"{version.major}.{version.minor + 1}"),
                                   Version(f"{version.major}.{version.minor + 1}.1")))
            if version.micro:
                candidates.append(Version(f"{version.major}.{version.minor}.{version.micro - 1}"))
            if version.minor:
                candidates.extend((Version(f"{version.major}.{version.minor - 1}"),
                                   Version(f"{version.major}.{version.minor - 1}.1"),
                                   Version(f"{version.major}.{version.minor - 1}.999999"),
                                   Version(f"{version.major}.{version.minor - 1}.post1")))
    return list(dict.fromkeys(candidates))


def _has_intersection(specifiers: list[str]) -> bool:
    if not specifiers:
        return True
    sets = [SpecifierSet(value) for value in specifiers]
    return any(all(version in spec for spec in sets) for version in _candidates(specifiers))


def _finding(code: str, package: str, message: str, dependencies: list[Dependency]) -> dict[str, Any]:
    return {
        "code": code,
        "package": package,
        "message": message,
        "locations": sorted({str(dep.source) for dep in dependencies}),
    }


def analyze(project: Path, constraints_path: Path | None = None, lock_path: Path | None = None,
            environment: dict[str, str] | None = None,
            selected_extras: set[str] | None = None) -> tuple[list[dict[str, Any]], list[Diagnostic]]:
    root = project if project.is_dir() else project.parent
    pyproject = root / "pyproject.toml" if project.is_dir() else project
    dependencies = parse_project(pyproject)
    diagnostics: list[Diagnostic] = []
    if constraints_path is None:
        candidate = root / "constraints.txt"
        constraints_path = candidate if candidate.exists() else None
    if constraints_path:
        constrained, constraint_diagnostics = parse_constraints(constraints_path)
        dependencies.extend(constrained)
        diagnostics.extend(constraint_diagnostics)

    env = default_environment()
    if environment:
        env.update(environment)
    selected_extras = selected_extras or set()
    active = [
        dep for dep in dependencies
        if (not dep.kind.startswith("extra:") or dep.kind[6:] in selected_extras)
        and _active(dep, env)
    ]
    declared = [dep for dep in active if dep.kind != "constraint"]
    constraint_map: dict[str, list[Dependency]] = defaultdict(list)
    for dep in active:
        if dep.kind == "constraint":
            constraint_map[dep.name].append(dep)
    grouped: dict[str, list[Dependency]] = defaultdict(list)
    for dep in declared:
        grouped[dep.name].append(dep)

    findings: list[dict[str, Any]] = []
    for name in sorted(grouped):
        group = grouped[name] + constraint_map[name]
        bounded = [dep for dep in group if dep.specifier]
        if len(bounded) > 1 and not _has_intersection([dep.specifier for dep in bounded]):
            findings.append(_finding("VERSION_CONFLICT", name,
                                     "active version requirements have no common version", bounded))

    if lock_path is None:
        candidate_lock = root / "lock.json"
        lock_path = candidate_lock if candidate_lock.exists() else None
    if lock_path:
        try:
            data = json.loads(lock_path.read_text(encoding="utf-8"))
            if not isinstance(data, dict) or not isinstance(data.get("packages"), list):
                raise TypeError("expected an object with a packages array")
            locked = {}
            for item in data["packages"]:
                if not isinstance(item, dict) or not isinstance(item.get("name"), str) or not isinstance(item.get("version"), str):
                    raise TypeError("each package needs string name and version fields")
                locked[item["name"].lower().replace("_", "-").replace(".", "-")] = item
        except (OSError, json.JSONDecodeError, ValueError, TypeError) as exc:
            raise ValueError(f"{lock_path}: invalid lock metadata: {exc}") from exc
        for name in sorted(grouped):
            group = grouped[name]
            item = locked.get(name)
            if item is None:
                findings.append(_finding("LOCK_MISSING", name, "no lock pin exists for active dependency", group))
                continue
            version = item["version"]
            if not all(not dep.specifier or Version(version) in SpecifierSet(dep.specifier) for dep in group):
                findings.append(_finding("LOCK_VERSION_MISMATCH", name,
                                         f"locked version {version} does not satisfy all active requirements", group))
            requested_extras = sorted({extra for dep in group if dep.kind != "constraint" for extra in dep.extras})
            locked_extras = sorted(set(item.get("extras", [])))
            if requested_extras != locked_extras:
                findings.append(_finding("LOCK_EXTRA_MISMATCH", name,
                                         f"requested extras {requested_extras} differ from locked extras {locked_extras}", group))
            lock_marker = item.get("marker")
            if lock_marker and not Marker(lock_marker).evaluate(env):
                findings.append(_finding("LOCK_MARKER_MISMATCH", name,
                                         "lock entry marker is not applicable in the selected environment", group))
    return findings, diagnostics
