"""Deterministic environment expansion and dependency activation reports."""

from __future__ import annotations

import itertools
import re
from collections import defaultdict

from .markers import MarkerError, evaluate

MAX_MATRIX_SIZE = 256
MAX_REQUIREMENTS = 10_000
MAX_DEPENDENCY_DEPTH = 128
AXES = ("python_versions", "implementations", "operating_systems", "architectures")


class PlannerError(ValueError):
    """Invalid metadata or an exceeded planner bound."""


def _slug(value: str) -> str:
    return re.sub(r"[-_.]+", "-", value).lower()


def _package_name(value: object, field: str) -> str:
    if not isinstance(value, str) or not re.fullmatch(r"[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?", value):
        raise PlannerError(f"{field} must be a valid non-empty package name")
    return _slug(value)


def _environments(matrix: dict) -> list[dict[str, str]]:
    if not isinstance(matrix, dict):
        raise PlannerError("matrix must be an object")
    missing = [axis for axis in AXES if not isinstance(matrix.get(axis), list) or not matrix[axis]]
    if missing:
        raise PlannerError("matrix axes must be non-empty arrays: " + ", ".join(missing))
    for axis in AXES:
        if any(not isinstance(value, str) or not value for value in matrix[axis]):
            raise PlannerError(f"matrix.{axis} values must be non-empty strings")
    count = 1
    for axis in AXES:
        count *= len(matrix[axis])
    if count > MAX_MATRIX_SIZE:
        raise PlannerError(f"matrix expands to {count} environments; limit is {MAX_MATRIX_SIZE}")
    for axis in AXES:
        if len(set(matrix[axis])) != len(matrix[axis]):
            raise PlannerError(f"matrix.{axis} values must be unique")
    result = []
    for python, implementation, system, machine in itertools.product(*(matrix[a] for a in AXES)):
        parts = python.split(".")
        if len(parts) < 2 or not all(part.isdigit() for part in parts):
            raise PlannerError(f"unsupported Python version {python!r}; use numeric dot versions")
        is_windows = system.lower() == "windows"
        result.append({
            "python_version": ".".join(parts[:2]), "python_full_version": python,
            "implementation_name": implementation, "sys_platform": {
                "windows": "win32", "linux": "linux", "darwin": "darwin",
                "macos": "darwin",
            }.get(system.lower(), system.lower()),
            "platform_system": system, "platform_machine": machine,
            "os_name": "nt" if is_windows else "posix",
        })
    return result


def plan(metadata: dict) -> dict:
    """Build a bounded activation matrix from ``matrix``, ``requirements`` and coverage."""
    if not isinstance(metadata, dict):
        raise PlannerError("input must be a JSON object")
    requirements = metadata.get("requirements", [])
    if not isinstance(requirements, list):
        raise PlannerError("requirements must be an array")
    record_count = 0

    def count_records(records: list, depth: int = 0) -> None:
        nonlocal record_count
        if depth > MAX_DEPENDENCY_DEPTH:
            raise PlannerError(f"dependency nesting exceeds {MAX_DEPENDENCY_DEPTH}")
        for record in records:
            record_count += 1
            if record_count > MAX_REQUIREMENTS:
                raise PlannerError(f"requirements exceed {MAX_REQUIREMENTS} records")
            if isinstance(record, dict):
                dependencies = record.get("dependencies", [])
                if not isinstance(dependencies, list):
                    raise PlannerError("requirement.dependencies must be an array")
                count_records(dependencies, depth + 1)

    count_records(requirements)
    environments = _environments(metadata.get("matrix", {}))
    coverage = metadata.get("required_packages", [])
    if not isinstance(coverage, list) or any(not isinstance(name, str) for name in coverage):
        raise PlannerError("required_packages must be an array of strings")
    requested_coverage = {_slug(name) for name in coverage}
    for name in coverage:
        _package_name(name, "required_packages entries")
    reports = []
    for environment in environments:
        active: dict[str, list[dict]] = defaultdict(list)
        inactive = []
        diagnostics = []
        def visit(record: dict, path: tuple[str, ...], inherited_extras: tuple[str, ...],
                  ancestry: tuple[str, ...], environment: dict[str, str], active: dict[str, list[dict]],
                  inactive: list[dict], diagnostics: list[dict]) -> None:
            if not isinstance(record, dict) or not isinstance(record.get("name"), str):
                diagnostics.append({"code": "INVALID_REQUIREMENT", "path": list(path),
                                    "message": "requirement must have a string name"})
                return
            name = record["name"]
            try:
                normalized = _package_name(name, "requirement.name")
            except PlannerError as exc:
                diagnostics.append({"code": "INVALID_REQUIREMENT", "path": list(path),
                                    "message": str(exc)})
                return
            declared_extras = record.get("extras", [])
            if not isinstance(declared_extras, list) or any(not isinstance(x, str) for x in declared_extras):
                diagnostics.append({"code": "INVALID_REQUIREMENT", "path": list(path + (name,)),
                                    "message": "requirement.extras must be an array of strings"})
                return
            if any(not extra for extra in declared_extras):
                diagnostics.append({"code": "INVALID_REQUIREMENT", "path": list(path + (name,)),
                                    "message": "requirement.extras values must be non-empty strings"})
                return
            extras = tuple(sorted(set(inherited_extras) | set(declared_extras)))
            version = record.get("version")
            if version is not None and (not isinstance(version, str) or not version):
                diagnostics.append({"code": "INVALID_REQUIREMENT", "path": list(path + (name,)),
                                    "message": "requirement.version must be a non-empty string"})
                return
            marker = record.get("marker")
            if marker is not None and not isinstance(marker, str):
                diagnostics.append({"code": "INVALID_REQUIREMENT", "path": list(path + (name,)),
                                    "message": "requirement.marker must be a string"})
                return
            if normalized in ancestry:
                diagnostics.append({"code": "DEPENDENCY_CYCLE", "path": list(path + (name,)),
                                    "message": f"dependency cycle reaches {name}"})
                return
            active_here = True
            if marker is not None:
                try:
                    active_here = any(evaluate(marker, environment, extra) for extra in (extras or ("",)))
                except MarkerError as exc:
                    active_here = False
                    diagnostics.append({"code": "UNSUPPORTED_MARKER", "package": name,
                                        "marker": marker, "message": str(exc)})
            current_path = path + (name,)
            item = {"name": name, "version": version, "marker": marker,
                    "path": list(current_path), "extras": list(extras)}
            if active_here:
                active[normalized].append(item)
                for child in record.get("dependencies", []):
                    visit(child, current_path, extras, ancestry + (normalized,), environment,
                          active, inactive, diagnostics)
            else:
                inactive.append(item)

        for requirement in requirements:
            visit(requirement, (), (), (), environment, active, inactive, diagnostics)
        conflicts = []
        for name, entries in sorted(active.items()):
            versions = sorted({str(entry["version"]) for entry in entries if entry["version"] is not None})
            if len(versions) > 1:
                conflicts.append({"code": "VERSION_CONFLICT", "package": name,
                                  "versions": versions,
                                  "paths": sorted(entry["path"] for entry in entries)})
        missing_coverage = sorted(requested_coverage - active.keys())
        label = "-".join((environment["python_full_version"], environment["implementation_name"],
                          environment["platform_system"], environment["platform_machine"]))
        reports.append({
            "environment": environment, "label": label,
            "active": [entry for name in sorted(active) for entry in sorted(
                active[name], key=lambda item: (item["path"], item["version"] or ""))],
            "inactive": sorted(inactive, key=lambda item: (item["name"], item["path"])),
            "missing_coverage": missing_coverage, "conflicts": conflicts,
            "diagnostics": sorted(diagnostics, key=lambda item: (item["code"], item.get("package", ""),
                                                                    item["message"])),
        })
    return {"schema_version": 1, "environment_count": len(reports), "environments": reports}
