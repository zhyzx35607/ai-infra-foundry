"""Deterministic bounded backtracking resolver over supplied package metadata."""

from __future__ import annotations

from typing import Any

from .model import (
    Package,
    PackageMetadata,
    Release,
    Requirement,
    SearchBudget,
    SearchState,
    Version,
)
from .requirements import marker_applies, normalize_name, parse_requirement, satisfies


class ResolutionConflict(ValueError):
    def __init__(self, report: dict[str, Any]):
        self.report = report
        super().__init__(report["message"])


def load_metadata(data: dict[str, Any]) -> PackageMetadata:
    packages: dict[str, Package] = {}
    raw_packages = data.get("packages", data)
    records = (
        [(raw_package["name"], raw_package.get("versions", [])) for raw_package in raw_packages]
        if isinstance(raw_packages, list)
        else list(raw_packages.items())
    )
    for raw_name, raw_releases in records:
        name = normalize_name(raw_name)
        releases = []
        for raw_release in raw_releases:
            version_text = str(raw_release["version"])
            version = Version.parse(version_text)
            dependencies = tuple(
                parse_requirement(text, f"{name}=={version_text}")
                for text in raw_release.get("dependencies", [])
            )
            releases.append(
                Release(
                    version, version_text, dependencies, raw_release.get("requires_python", "*")
                )
            )
        if name in packages:
            raise ValueError(f"duplicate package metadata for {name}")
        packages[name] = Package(
            name, tuple(sorted(releases, key=lambda release: release.version, reverse=True))
        )
    return PackageMetadata(packages)


def _active(
    requirement: Requirement, python_version: str, extras: frozenset[str] = frozenset()
) -> bool:
    return marker_applies(requirement.marker, python_version, extras)


def _expand(
    state: SearchState, python_version: str
) -> tuple[SearchState | None, dict[str, Any] | None]:
    updated = SearchState(
        dict(state.selected), {name: list(reqs) for name, reqs in state.constraints.items()}
    )
    while True:
        changed = False
        for name in sorted(updated.selected):
            release = updated.selected[name]
            extras = frozenset(
                extra
                for requirement in updated.constraints.get(name, [])
                for extra in requirement.extras
            )
            for dependency in release.dependencies:
                if not _active(dependency, python_version, extras):
                    continue
                active = updated.constraints.setdefault(dependency.name, [])
                if dependency not in active:
                    active.append(dependency)
                    changed = True
        conflict = _first_conflict(updated, python_version)
        if conflict:
            return None, conflict
        if not changed:
            return updated, None


def _first_conflict(state: SearchState, python_version: str) -> dict[str, Any] | None:
    for name in sorted(state.constraints):
        requirements = [req for req in state.constraints[name] if _active(req, python_version)]
        if not requirements:
            continue
        if name not in state.selected:
            continue
        if not all(satisfies(state.selected[name].version, req.specifier) for req in requirements):
            return _conflict(
                name,
                requirements,
                [state.selected[name].version_text],
                f"selected version {state.selected[name].version_text} violates a requirement",
            )
    return None


def resolve(
    metadata: PackageMetadata | dict[str, Any],
    requirements: list[str],
    python_version: str,
    search_limit: int = 10000,
) -> dict[str, Any]:
    if search_limit < 1:
        raise ValueError("search_limit must be positive")
    catalog = load_metadata(metadata) if isinstance(metadata, dict) else metadata
    roots = [parse_requirement(text) for text in requirements]
    roots = [req for req in roots if _active(req, python_version)]
    budget = SearchBudget(search_limit)
    conflicts: list[dict[str, Any]] = []

    def search(current: SearchState) -> SearchState | None:
        expanded, conflict = _expand(current, python_version)
        if conflict:
            conflicts.append(conflict)
            return None
        assert expanded is not None
        unresolved = sorted(name for name in expanded.constraints if name not in expanded.selected)
        if not unresolved:
            return expanded
        name = unresolved[0]
        package = catalog.packages.get(name)
        constraints = [req for req in expanded.constraints[name] if _active(req, python_version)]
        if package is None:
            conflicts.append(_conflict(name, constraints, [], "package metadata is missing"))
            return None
        python_release = Version.parse(python_version)
        candidates = [
            release
            for release in package.releases
            if satisfies(python_release, release.requires_python)
            and all(satisfies(release.version, req.specifier) for req in constraints)
        ]
        if not candidates:
            conflicts.append(
                _conflict(
                    name,
                    constraints,
                    [release.version_text for release in package.releases],
                    "no release satisfies all requirements",
                )
            )
            return None
        for release in candidates:
            if budget.attempts >= budget.limit:
                budget.exhausted = True
                return None
            budget.attempts += 1
            branch = SearchState(
                dict(expanded.selected),
                {key: list(value) for key, value in expanded.constraints.items()},
            )
            branch.selected[name] = release
            branch.constraints[name] = constraints
            result = search(branch)
            if result is not None:
                return result
            if budget.exhausted:
                return None
        return None

    initial = SearchState(constraints={})
    for requirement in roots:
        initial.constraints.setdefault(requirement.name, []).append(requirement)
    solved = search(initial)
    if solved is None:
        if budget.exhausted:
            report = {
                "status": "limit_reached",
                "attempts": budget.attempts,
                "limit": budget.limit,
                "message": f"search limit of {budget.limit} candidate attempts reached",
            }
        else:
            report = conflicts[-1] if conflicts else _conflict("<roots>", roots, [], "no solution")
            report.update(status="unsatisfiable", attempts=budget.attempts)
        raise ResolutionConflict(report)
    selected = solved.selected
    edges = []
    for name in sorted(selected):
        release = selected[name]
        extras = frozenset(
            extra for requirement in solved.constraints[name] for extra in requirement.extras
        )
        for requirement in release.dependencies:
            if _active(requirement, python_version, extras):
                edges.append(
                    {
                        "from": name,
                        "to": requirement.name,
                        "constraint": requirement.specifier,
                        "marker": requirement.marker,
                    }
                )
    packages = {}
    for name in sorted(selected):
        release = selected[name]
        applicable = [req for req in solved.constraints[name] if _active(req, python_version)]
        packages[name] = {
            "version": release.version_text,
            "selected_because": [
                {"requirement": req.specifier, "source": req.source}
                for req in sorted(applicable, key=lambda req: (req.source, req.specifier))
            ],
        }
    return {
        "schema": 1,
        "python_version": python_version,
        "packages": packages,
        "dependency_edges": sorted(
            edges, key=lambda edge: (edge["from"], edge["to"], edge["constraint"])
        ),
        "search": {"candidate_attempts": budget.attempts, "limit": budget.limit},
    }


def _conflict(
    name: str, requirements: list[Requirement], versions: list[str], message: str
) -> dict[str, Any]:
    return {
        "package": name,
        "message": message,
        "requirements": [
            {"constraint": req.specifier, "source": req.source}
            for req in sorted(requirements, key=lambda item: (item.source, item.specifier))
        ],
        "available_versions": versions,
    }


def explain_conflict(
    metadata: PackageMetadata | dict[str, Any],
    requirements: list[str],
    python_version: str,
    search_limit: int = 10000,
) -> dict[str, Any]:
    try:
        resolve(metadata, requirements, python_version, search_limit)
    except ResolutionConflict as conflict:
        report = dict(conflict.report)
        if report.get("status") == "unsatisfiable":
            core = list(requirements)
            index = 0
            while index < len(core):
                trial = core[:index] + core[index + 1 :]
                try:
                    resolve(metadata, trial, python_version, search_limit)
                except ResolutionConflict as trial_conflict:
                    if trial_conflict.report.get("status") == "unsatisfiable":
                        core = trial
                        continue
                index += 1
            report["minimal_requirement_set"] = core
        else:
            report["minimal_requirement_set"] = []
        return report
    return {"status": "satisfiable", "message": "requirements have a valid lock plan"}
