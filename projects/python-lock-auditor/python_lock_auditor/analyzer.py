"""Marker-aware lock graph validation and deterministic findings."""

from __future__ import annotations

from collections import defaultdict, deque
from typing import Any

from packaging.markers import Marker, default_environment
from packaging.specifiers import SpecifierSet
from packaging.version import InvalidVersion, Version

from .model import LockedPackage, Requirement


def _active(marker: str, environment: dict[str, str], extra: str = "") -> bool:
    if not marker:
        return True
    env = dict(environment)
    env["extra"] = extra
    return Marker(marker).evaluate(env)


def _finding(code: str, name: str, message: str, severity: str, locations: list[str]) -> dict[str, Any]:
    return {"code": code, "package": name, "message": message, "severity": severity,
            "locations": sorted(set(locations))}


def analyze(declarations: list[Requirement], packages: list[LockedPackage],
            environment: dict[str, str] | None = None, extras: set[str] | None = None,
            severity_policy: dict[str, str] | None = None) -> dict[str, Any]:
    env = default_environment()
    env.update(environment or {})
    selected = {value.lower().replace("_", "-") for value in (extras or set())}
    policy = severity_policy or {}
    locked = {package.name: package for package in packages}
    roots = [item for item in declarations if (item.group == "runtime" or item.group in selected)
             and _active(item.marker, env, item.group if item.group != "runtime" else "")]
    eligible = {package.name for package in packages if not package.marker or
                (not package.marker.startswith("pipenv:") and _active(package.marker, env, ""))}
    adjacency: dict[str, set[str]] = defaultdict(set)
    edge_requirements: dict[str, list[Requirement]] = defaultdict(list)
    active = {item.name: [item] for item in roots}
    queue = deque(item.name for item in roots)
    expanded: set[str] = set()
    while queue:
        parent = queue.popleft()
        if parent in expanded:
            continue
        expanded.add(parent)
        package = locked.get(parent)
        for edge in package.dependencies if package is not None else ():
            if not _active(edge.marker, env):
                continue
            adjacency[parent].add(edge.name)
            edge_requirements[edge.name].append(edge)
            if edge.name not in active:
                active[edge.name] = []
                queue.append(edge.name)
            active[edge.name].append(edge)

    findings: list[dict[str, Any]] = []
    for name in sorted(active):
        requirements = active[name]
        package = locked.get(name)
        locations = [item.source for item in requirements]
        if package is None:
            findings.append(_finding("LOCK_MISSING", name, "reachable requirement has no lock entry",
                                     policy.get("LOCK_MISSING", "error"), locations))
            continue
        try:
            version = Version(package.version)
        except InvalidVersion:
            findings.append(_finding("INVALID_LOCK_VERSION", name, f"invalid locked version {package.version!r}",
                                     policy.get("INVALID_LOCK_VERSION", "error"), [package.source]))
            continue
        bad = [item for item in requirements if item.specifier and version not in SpecifierSet(item.specifier)]
        if bad:
            findings.append(_finding("LOCK_VERSION_MISMATCH", name,
                                     f"locked version {package.version} violates active requirement(s)",
                                     policy.get("LOCK_VERSION_MISMATCH", "error"), locations))
    reachable = set(active)
    for package in packages:
        if package.name not in eligible:
            continue
        if package.name not in reachable:
            findings.append(_finding("LOCK_ORPHAN", package.name, "locked package is unreachable from active roots",
                                     policy.get("LOCK_ORPHAN", "warning"), [package.source]))

    conflicts: dict[str, list[Requirement]] = defaultdict(list)
    for name, requirements in active.items():
        bounded = [item for item in requirements if item.specifier]
        if len(bounded) > 1 and not _intersects([item.specifier for item in bounded]):
            conflicts[name].extend(bounded)
    for name, requirements in sorted(conflicts.items()):
        findings.append(_finding("VERSION_CONFLICT", name, "reachable requirements have disjoint version ranges",
                                 policy.get("VERSION_CONFLICT", "error"), [item.source for item in requirements]))
    cycles = _cycles(adjacency)
    for cycle in cycles:
        findings.append(_finding("DEPENDENCY_CYCLE", cycle[0], "dependency cycle: " + " -> ".join(cycle),
                                 policy.get("DEPENDENCY_CYCLE", "warning"),
                                 [locked[name].source for name in cycle if name in locked]))
    edges = []
    for source in sorted(adjacency):
        for target in sorted(adjacency[source]):
            requirement = next(item for item in edge_requirements[target] if item.name == target)
            edges.append({"from": source, "to": target, "marker": requirement.marker,
                          "specifier": requirement.specifier, "provenance": "transitive"})
    graph_nodes = [{"name": name, "version": locked[name].version if name in locked else None,
                    "provenance": "direct" if any(item.name == name for item in roots) else "transitive",
                    "extras": sorted({extra for item in active[name] for extra in item.extras})}
                   for name in sorted(active)]
    findings.sort(key=lambda item: (item["package"], item["code"], item["locations"], item["message"]))
    return {"diagnostics": [], "findings": findings, "graph": {"nodes": graph_nodes, "edges": edges,
            "cycles": [list(cycle) for cycle in cycles]},
            "summary": {"direct": sum(node["provenance"] == "direct" for node in graph_nodes),
                        "transitive": sum(node["provenance"] == "transitive" for node in graph_nodes),
                        "locked": len(packages)}}


def _intersects(specifiers: list[str]) -> bool:
    sets = [SpecifierSet(value) for value in specifiers]
    candidates = [Version(value) for value in ("0", "1", "2", "10", "999999")]
    for specifier in specifiers:
        for item in SpecifierSet(specifier):
            try:
                version = Version(item.version.removesuffix(".*"))
            except InvalidVersion:
                continue
            candidates.extend((version, Version(f"{version.major}.{version.minor}.{version.micro + 1}")))
    return any(all(candidate in spec for spec in sets) for candidate in candidates)


def _cycles(adjacency: dict[str, set[str]]) -> list[tuple[str, ...]]:
    visited: set[str] = set()
    active: list[str] = []
    active_set: set[str] = set()
    found: set[tuple[str, ...]] = set()

    def visit(node: str) -> None:
        if node in active_set:
            cycle = active[active.index(node):]
            rotations = [tuple(cycle[index:] + cycle[:index]) for index in range(len(cycle))]
            found.add(min(rotations))
            return
        if node in visited:
            return
        visited.add(node)
        active.append(node)
        active_set.add(node)
        for child in sorted(adjacency.get(node, set())):
            visit(child)
        active.pop()
        active_set.remove(node)

    for node in sorted(adjacency):
        visit(node)
    return sorted(found)
