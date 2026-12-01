"""Bounded parsers for PEP 621 metadata and common lockfile shapes."""

from __future__ import annotations

import json
import tomllib
from pathlib import Path
from typing import Any

from packaging.requirements import InvalidRequirement
from packaging.requirements import Requirement as PepRequirement

from .model import LockedPackage, ParseIssue, Requirement, normalize_name

MAX_INPUT_BYTES = 4_000_000
MAX_PACKAGES = 50_000


class InputError(ValueError):
    """Malformed or out-of-bounds input with a stable diagnostic code."""

    def __init__(self, code: str, message: str, source: str):
        self.code, self.message, self.source = code, message, source
        super().__init__(f"{source}: {message}")


def _read(path: Path) -> bytes:
    try:
        if path.stat().st_size > MAX_INPUT_BYTES:
            raise InputError("input-too-large", f"input exceeds {MAX_INPUT_BYTES} bytes", str(path))
        return path.read_bytes()
    except OSError as exc:
        raise InputError("invalid-input", str(exc), str(path)) from exc


def _requirement(raw: str, source: str, group: str = "runtime", direct: bool = True) -> Requirement:
    try:
        parsed = PepRequirement(raw)
    except InvalidRequirement as exc:
        raise InputError("unsupported-requirement", str(exc), source) from exc
    if parsed.url:
        raise InputError("unsupported-requirement", "direct URL requirements are unsupported", source)
    return Requirement(
        normalize_name(parsed.name), str(parsed.specifier),
        tuple(sorted(normalize_name(value) for value in parsed.extras)),
        str(parsed.marker) if parsed.marker else "", source, group, direct,
    )


def parse_project(path: Path) -> tuple[list[Requirement], list[ParseIssue]]:
    try:
        data = tomllib.loads(_read(path).decode("utf-8"))
    except (UnicodeDecodeError, tomllib.TOMLDecodeError) as exc:
        raise InputError("invalid-pyproject", str(exc), str(path)) from exc
    project = data.get("project", {})
    if not isinstance(project, dict):
        raise InputError("invalid-pyproject", "[project] must be a table", str(path))
    if any(key in project.get("dynamic", []) for key in ("dependencies", "optional-dependencies")):
        raise InputError("unsupported-metadata", "dynamic dependency metadata cannot be evaluated", str(path))
    result: list[Requirement] = []
    for key, values in (("dependencies", project.get("dependencies", [])),):
        if not isinstance(values, list) or not all(isinstance(value, str) for value in values):
            raise InputError("invalid-pyproject", f"project.{key} must be an array of strings", str(path))
        result.extend(_requirement(value, f"{path} [project.{key}]") for value in values)
    optional = project.get("optional-dependencies", {})
    if not isinstance(optional, dict):
        raise InputError("invalid-pyproject", "optional-dependencies must be a table", str(path))
    for extra, values in sorted(optional.items()):
        if not isinstance(values, list) or not all(isinstance(value, str) for value in values):
            raise InputError("invalid-pyproject", f"optional group {extra} must be an array", str(path))
        result.extend(_requirement(value, f"{path} [project.optional-dependencies.{extra}]", normalize_name(extra))
                      for value in values)
    return result, []


def _lock_requirement(name: str, value: Any, source: str) -> Requirement:
    if isinstance(value, str):
        if value == "*":
            specifier = ""
        elif value.startswith("^"):
            from packaging.specifiers import SpecifierSet
            from packaging.version import Version
            version = Version(value[1:])
            if version.major:
                upper = f"{version.major + 1}.0"
            elif version.minor:
                upper = f"0.{version.minor + 1}.0"
            else:
                upper = f"0.0.{version.micro + 1}"
            specifier = str(SpecifierSet(f">={version},<{upper}"))
        elif value.startswith("~") and not value.startswith("~="):
            from packaging.version import Version
            version = Version(value[1:])
            specifier = f">={version},<{version.major}.{version.minor + 1}"
        else:
            specifier = value if value.startswith(("=", "<", ">", "!", "~")) else f"=={value}"
        return Requirement(normalize_name(name), specifier, source=source, direct=False)
    if isinstance(value, dict):
        version = value.get("version", "")
        specifier = str(version) if str(version).startswith(("=", "<", ">", "!", "~")) else (f"=={version}" if version else "")
        marker = str(value.get("markers", value.get("marker", "")) or "")
        if marker:
            from packaging.markers import Marker
            marker = str(Marker(marker))
        return Requirement(normalize_name(name), specifier, tuple(sorted(normalize_name(e) for e in value.get("extras", []))), marker, source, "runtime", False)
    raise InputError("invalid-lock", f"dependency {name!r} has unsupported shape", source)


def _package(name: str, version: Any, source: str, dependencies: Any = None, extras: Any = None, marker: str = "") -> LockedPackage:
    if not isinstance(name, str) or not isinstance(version, (str, int, float)) or not str(version):
        raise InputError("invalid-lock", "package requires a name and version", source)
    parsed_dependencies: list[Requirement] = []
    if dependencies is not None:
        if not isinstance(dependencies, dict):
            raise InputError("invalid-lock", f"dependencies for {name} must be an object", source)
        parsed_dependencies = [_lock_requirement(dep, value, source) for dep, value in sorted(dependencies.items())]
    if extras is not None and (not isinstance(extras, list) or not all(isinstance(item, str) for item in extras)):
        raise InputError("invalid-lock", f"extras for {name} must be a string array", source)
    normalized_version = str(version).removeprefix("==")
    return LockedPackage(normalize_name(name), normalized_version, tuple(parsed_dependencies),
                         tuple(sorted(normalize_name(e) for e in (extras or []))), source, marker)


def _toml_packages(data: dict[str, Any], path: Path) -> list[LockedPackage]:
    packages: list[LockedPackage] = []
    # Poetry v1/v2 lock format.
    if isinstance(data.get("package"), list):
        for item in data["package"]:
            if not isinstance(item, dict):
                raise InputError("invalid-lock", "package entries must be tables", str(path))
            marker = str(item.get("marker", "") or "")
            if marker:
                from packaging.markers import Marker
                marker = str(Marker(marker))
            packages.append(_package(item.get("name"), item.get("version"), str(path), item.get("dependencies"), marker=marker))
        return packages
    # PDM lock format: groups map to arrays of package records.
    groups = data.get("groups")
    if isinstance(groups, dict):
        for group, items in sorted(groups.items()):
            if not isinstance(items, list):
                raise InputError("invalid-lock", f"group {group} must be an array", str(path))
            for item in items:
                if not isinstance(item, dict):
                    raise InputError("invalid-lock", "group entries must be tables", str(path))
                packages.append(_package(item.get("name"), item.get("version"), str(path), item.get("dependencies"),
                                         item.get("extras"), str(item.get("marker", "") or "")))
        return packages
    raise InputError("invalid-lock", "TOML lock must contain Poetry package[] or PDM groups", str(path))


def _json_packages(data: Any, path: Path) -> list[LockedPackage]:
    if not isinstance(data, dict):
        raise InputError("invalid-lock", "JSON lock must contain an object", str(path))
    if "default" in data or "develop" in data:
        entries = []
        for section in ("default", "develop"):
            table = data.get(section, {})
            if not isinstance(table, dict):
                raise InputError("invalid-lock", f"{section} must be an object", str(path))
            entries.extend((name, item, section) for name, item in sorted(table.items()))
        packages = [_package(name, item.get("version") if isinstance(item, dict) else item, str(path),
                         item.get("dependencies") if isinstance(item, dict) else None,
                         item.get("extras") if isinstance(item, dict) else None,
                         str(item.get("markers", "") or "") if isinstance(item, dict) else section)
                for name, item, section in entries]
        return [LockedPackage(item.name, item.version, item.dependencies, item.extras, item.source,
                              "" if group == "default" else f'pipenv:{group}')
                for item, (_, _, group) in zip(packages, entries)]
    items = data.get("packages")
    if not isinstance(items, list):
        raise InputError("invalid-lock", "JSON lock must have a packages array", str(path))
    packages = []
    for item in items:
        if not isinstance(item, dict):
            raise InputError("invalid-lock", "package entries must be objects", str(path))
        packages.append(_package(item.get("name"), item.get("version"), str(path), item.get("dependencies"),
                                 item.get("extras"), str(item.get("marker", "") or "")))
    return packages


def parse_lock(path: Path) -> list[LockedPackage]:
    raw = _read(path)
    if path.name.lower() in {"poetry.lock", "pdm.lock"} or path.suffix.lower() == ".toml":
        try:
            packages = _toml_packages(tomllib.loads(raw.decode("utf-8")), path)
        except (UnicodeDecodeError, tomllib.TOMLDecodeError) as exc:
            raise InputError("invalid-lock", str(exc), str(path)) from exc
    elif path.name.lower() == "pipfile.lock" or path.suffix.lower() == ".json":
        try:
            packages = _json_packages(json.loads(raw), path)
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise InputError("invalid-lock", str(exc), str(path)) from exc
    else:
        packages = []
        for line_number, line in enumerate(raw.decode("utf-8").splitlines(), 1):
            text = line.strip()
            if not text or text.startswith("#"):
                continue
            if text.startswith(("-", "\\")) or "\\" in text:
                raise InputError("unsupported-lock", "options and includes are unsupported", f"{path}:{line_number}")
            if " #" in text:
                text = text.split(" #", 1)[0].rstrip()
            dep = _requirement(text, f"{path}:{line_number}", direct=True)
            exact = dep.specifier
            if not exact.startswith("==") or "," in exact or "*" in exact:
                raise InputError("invalid-lock", "requirements lock entries must be exact versions", dep.source)
            packages.append(LockedPackage(dep.name, exact[2:], source=dep.source))
    if len(packages) > MAX_PACKAGES:
        raise InputError("input-too-large", f"lock exceeds {MAX_PACKAGES} packages", str(path))
    names = [item.name for item in packages]
    duplicates = sorted({name for name in names if names.count(name) > 1})
    if duplicates:
        raise InputError("duplicate-lock-package", f"duplicate locked packages: {', '.join(duplicates)}", str(path))
    return packages
