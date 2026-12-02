"""Bounded lock parsing, dependency evaluation, and wheel tag auditing."""

from __future__ import annotations

import json
import re
import tomllib
from collections import defaultdict, deque
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from packaging.markers import Marker, default_environment
from packaging.requirements import Requirement as PepRequirement
from packaging.specifiers import SpecifierSet
from packaging.tags import Tag, parse_tag
from packaging.utils import InvalidWheelFilename, parse_wheel_filename
from packaging.version import InvalidVersion, Version

MAX_BYTES = 4_000_000
MAX_PACKAGES = 50_000
MAX_WHEELS_PER_PACKAGE = 128


class InputError(ValueError):
    def __init__(self, code: str, message: str, location: str):
        self.code, self.message, self.location = code, message, location
        super().__init__(message)


def normalize(name: str) -> str:
    return re.sub(r"[-_.]+", "-", name).lower()


@dataclass(frozen=True)
class Dependency:
    name: str
    specifier: str = ""
    marker: str = ""


@dataclass(frozen=True)
class Package:
    name: str
    version: str
    dependencies: tuple[Dependency, ...]
    wheels: tuple[str, ...]
    marker: str
    source: str
    root: bool


def _read(path: Path) -> bytes:
    try:
        if path.stat().st_size > MAX_BYTES:
            raise InputError("input-too-large", f"input exceeds {MAX_BYTES} bytes", str(path))
        return path.read_bytes()
    except OSError as exc:
        raise InputError("invalid-input", str(exc), str(path)) from exc


def _dep(name: str, raw: Any, location: str) -> Dependency:
    if isinstance(raw, str):
        try:
            req = PepRequirement(f"{name}{raw if raw.startswith(('=', '<', '>', '!', '~')) else '==' + raw if raw != '*' else ''}")
        except Exception as exc:
            raise InputError("invalid-lock", f"invalid dependency {name}: {exc}", location) from exc
        return Dependency(normalize(name), str(req.specifier))
    if not isinstance(raw, dict):
        raise InputError("invalid-lock", f"dependency {name!r} must be string or object", location)
    spec = str(raw.get("version", ""))
    if spec and spec != "*" and not spec.startswith(("=", "<", ">", "!", "~")):
        spec = "==" + spec
    marker = str(raw.get("marker", raw.get("markers", "")) or "")
    if marker:
        try:
            marker = str(Marker(marker))
        except Exception as exc:
            raise InputError("invalid-lock", f"invalid marker for {name}: {exc}", location) from exc
    return Dependency(normalize(name), "" if spec == "*" else spec, marker)


def parse_lock(path: Path) -> list[Package]:
    raw = _read(path)
    try:
        if path.suffix.lower() == ".toml":
            data = tomllib.loads(raw.decode("utf-8"))
            records = data.get("package")
            if not isinstance(records, list):
                raise InputError("invalid-lock", "TOML lock must contain package array", str(path))
        else:
            data = json.loads(raw)
            if not isinstance(data, dict) or not isinstance(data.get("packages"), list):
                raise InputError("invalid-lock", "JSON lock must contain packages array", str(path))
            records = data["packages"]
    except InputError:
        raise
    except (UnicodeDecodeError, json.JSONDecodeError, tomllib.TOMLDecodeError) as exc:
        raise InputError("invalid-lock", str(exc), str(path)) from exc
    if len(records) > MAX_PACKAGES:
        raise InputError("input-too-large", f"lock exceeds {MAX_PACKAGES} packages", str(path))
    packages = []
    for i, item in enumerate(records):
        loc = f"{path}:package[{i}]"
        if not isinstance(item, dict) or not isinstance(item.get("name"), str) or not isinstance(item.get("version"), (str, int, float)):
            raise InputError("invalid-lock", "package requires name and version", loc)
        wheels = item.get("wheels", [])
        deps = item.get("dependencies", {})
        if not isinstance(wheels, list) or len(wheels) > MAX_WHEELS_PER_PACKAGE or not all(isinstance(w, str) for w in wheels):
            raise InputError("invalid-lock", f"wheels must be a string array of at most {MAX_WHEELS_PER_PACKAGE}", loc)
        if not isinstance(deps, dict):
            raise InputError("invalid-lock", "dependencies must be an object", loc)
        marker = str(item.get("marker", "") or "")
        if marker:
            try:
                marker = str(Marker(marker))
            except Exception as exc:
                raise InputError("invalid-lock", f"invalid package marker: {exc}", loc) from exc
        packages.append(Package(normalize(item["name"]), str(item["version"]).removeprefix("=="),
                                tuple(_dep(n, v, loc) for n, v in sorted(deps.items())),
                                tuple(sorted(wheels)), marker, loc, item.get("root", False) is True))
    names = [p.name for p in packages]
    if len(set(names)) != len(names):
        raise InputError("duplicate-lock-package", "duplicate normalized package names", str(path))
    return packages


def parse_target(raw: str) -> dict[str, str]:
    """Target syntax: NAME,python_version=3.12,implementation=cp,abi=cp312,platform=manylinux_2_17_x86_64."""
    fields = raw.split(",")
    if len(fields) < 2 or not fields[0] or any("=" not in f for f in fields[1:]):
        raise ValueError("target must be NAME,KEY=VALUE[,KEY=VALUE...]")
    target = {"name": fields[0]}
    for field in fields[1:]:
        key, value = field.split("=", 1)
        if key not in {"python_version", "implementation", "abi", "platform", "os_name", "sys_platform", "extra"} or not value:
            raise ValueError(f"unsupported or empty target field: {key}")
        if key in target:
            raise ValueError(f"duplicate target field: {key}")
        target[key] = value
    if not all(k in target for k in ("python_version", "implementation", "abi", "platform")):
        raise ValueError("target requires python_version, implementation, abi, and platform")
    return target


def _target_tags(target: dict[str, str]) -> set[Tag]:
    pyver = target["python_version"].replace(".", "")
    implementation = target["implementation"]
    interp = f"{implementation}{pyver}"
    abi = target["abi"]
    platforms = target["platform"].split("|")
    compatible = set()
    for platform in platforms:
        compatible.update(parse_tag(f"{interp}-{abi}-{platform}"))
        compatible.update(parse_tag(f"{interp}-abi3-{platform}"))
        compatible.update(parse_tag(f"{interp}-none-{platform}"))
        if implementation == "cp":
            compatible.update(parse_tag(f"cp{pyver}-abi3-{platform}"))
        compatible.update(parse_tag(f"py{pyver}-none-{platform}"))
        compatible.update(parse_tag(f"py{pyver[0]}-none-{platform}"))
    compatible.update(parse_tag("py3-none-any"))
    compatible.update(parse_tag("py2.py3-none-any"))
    return compatible


def _wheel_info(filename: str, package: Package, target_tags: set[Tag]) -> tuple[bool, str | None]:
    try:
        name, version, _build, tags = parse_wheel_filename(filename)
    except InvalidWheelFilename:
        return False, "invalid-wheel-filename"
    if normalize(str(name)) != package.name or version != Version(package.version):
        return False, "wheel-identity-mismatch"
    return bool(tags & target_tags), None


def _intersects(specs: list[str]) -> bool:
    # Candidate boundaries catch empty ranges without pretending to solve arbitrary prerelease policy.
    bounds = [Version(v) for v in ("0", "1", "2", "10", "999999")]
    for spec in specs:
        for item in SpecifierSet(spec):
            try:
                ver = Version(item.version.removesuffix(".*"))
                bounds.extend((ver, Version(f"{ver.major}.{ver.minor}.{ver.micro + 1}")))
            except InvalidVersion:
                pass
    return any(all(v in SpecifierSet(s) for s in specs) for v in bounds)


def audit(packages: list[Package], targets: list[dict[str, str]]) -> dict[str, Any]:
    env = default_environment()
    locked = {p.name: p for p in packages}
    target_reports = []
    for target in sorted(targets, key=lambda t: t["name"]):
        marker_env = dict(env)
        marker_env.update({k: v for k, v in target.items() if k != "name"})
        tags = _target_tags(target)
        eligible = [p for p in packages if not p.marker or Marker(p.marker).evaluate(marker_env)]
        marked = [p for p in eligible if p.root]
        if marked:
            roots = marked
        else:
            depended_on = {d.name for p in eligible for d in p.dependencies
                           if not d.marker or Marker(d.marker).evaluate(marker_env)}
            roots = [p for p in eligible if p.name not in depended_on] or eligible
        active: dict[str, list[tuple[Dependency | None, str]]] = defaultdict(list)
        queue = deque()
        for pkg in roots:
            active[pkg.name].append((None, "lock root"))
            queue.append(pkg.name)
        edges: list[dict[str, str]] = []
        expanded = set()
        while queue:
            name = queue.popleft()
            if name in expanded:
                continue
            expanded.add(name)
            pkg = locked[name]
            for dep in pkg.dependencies:
                if dep.marker and not Marker(dep.marker).evaluate(marker_env):
                    continue
                active[dep.name].append((dep, pkg.name))
                edges.append({"from": pkg.name, "to": dep.name, "specifier": dep.specifier, "marker": dep.marker})
                if dep.name not in expanded:
                    queue.append(dep.name)
        findings = []
        for name in sorted(active):
            pkg = locked.get(name)
            paths = sorted({parent for _, parent in active[name]})
            if pkg is None:
                findings.append({"code": "LOCK_MISSING", "package": name, "severity": "error",
                                 "message": "reachable dependency has no lock entry", "dependency_paths": paths})
                continue
            if pkg.marker and not Marker(pkg.marker).evaluate(marker_env):
                findings.append({"code": "MARKER_INCONSISTENCY", "package": name, "severity": "error",
                                 "message": "dependency path activates a package whose lock marker is false for target",
                                 "dependency_paths": paths})
            try:
                version = Version(pkg.version)
            except InvalidVersion:
                findings.append({"code": "INVALID_LOCK_VERSION", "package": name, "severity": "error",
                                 "message": f"invalid locked version {pkg.version!r}", "dependency_paths": paths})
                continue
            reqs = [d for d, _ in active[name] if d is not None and d.specifier]
            if any(version not in SpecifierSet(d.specifier) for d in reqs):
                findings.append({"code": "LOCK_VERSION_MISMATCH", "package": name, "severity": "error",
                                 "message": f"locked version {pkg.version} violates active constraint(s)", "dependency_paths": paths})
            if len(reqs) > 1 and not _intersects([d.specifier for d in reqs]):
                findings.append({"code": "VERSION_CONFLICT", "package": name, "severity": "error",
                                 "message": "dependency constraints have no common version", "dependency_paths": paths})
            if pkg.wheels:
                valid, malformed = [], []
                for wheel in pkg.wheels:
                    match, reason = _wheel_info(wheel, pkg, tags)
                    if match:
                        valid.append(wheel)
                    elif reason:
                        malformed.append({"wheel": wheel, "reason": reason})
                if not valid:
                    findings.append({"code": "NO_COMPATIBLE_WHEEL", "package": name, "severity": "error",
                                     "message": "no locked wheel matches target interpreter, ABI, and platform",
                                     "dependency_paths": paths,
                                     "unsupported": malformed or [{"feature": "wheel-tag", "reason": "tag-mismatch"}]})
            else:
                findings.append({"code": "WHEEL_METADATA_MISSING", "package": name, "severity": "warning",
                                 "message": "lock entry has no wheel filenames; compatibility cannot be established",
                                 "dependency_paths": paths,
                                 "unsupported": [{"feature": "wheel-metadata", "reason": "not-provided"}]})
        findings.sort(key=lambda f: (f["package"], f["code"], f["dependency_paths"]))
        target_reports.append({"target": target, "findings": findings,
                               "graph": {"nodes": sorted(active), "edges": sorted(edges, key=lambda e: (e["from"], e["to"]))},
                               "summary": {"reachable": len(active), "locked": len(packages),
                                           "compatible": not any(f["severity"] == "error" for f in findings)}})
    return {"diagnostics": [], "targets": target_reports}
