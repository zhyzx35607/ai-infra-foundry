"""Parse the deliberately small, safe subset of Python dependency metadata.

Public API:
    parse_pyproject(path) -> (list[Dependency], list[Diagnostic])
    parse_constraints(path) -> (list[Dependency], list[Diagnostic])

Dependency records retain their origin, extras, marker, and PEP 440
specifier.  No build backend or package installation is invoked.
"""

from __future__ import annotations

import re
import tomllib
from dataclasses import dataclass
from pathlib import Path

from packaging.requirements import InvalidRequirement, Requirement
from packaging.specifiers import InvalidSpecifier, SpecifierSet


@dataclass(frozen=True)
class SourceLocation:
    """Human-readable file and line location; line is absent for TOML keys."""

    file: str
    line: int | None = None
    section: str | None = None

    def __str__(self) -> str:
        where = f"{self.file}:{self.line}" if self.line is not None else self.file
        return f"{where} ({self.section})" if self.section else where


@dataclass(frozen=True)
class Dependency:
    """Normalized named dependency from a declaration or constraint."""

    name: str
    specifier: str = ""
    extras: tuple[str, ...] = ()
    marker: str | None = None
    source: SourceLocation = SourceLocation("<unknown>")
    raw: str = ""
    kind: str = "dependency"


@dataclass(frozen=True)
class Diagnostic:
    code: str
    message: str
    source: SourceLocation
    severity: str = "error"


class UnsupportedSyntax(ValueError):
    """Raised by strict parser entry points for syntax outside the subset."""

    def __init__(self, diagnostic: Diagnostic):
        self.code = diagnostic.code
        self.source = diagnostic.source
        self.message = diagnostic.message
        super().__init__(f"{diagnostic.source}: {diagnostic.message}")


_NAME = re.compile(r"^[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?$")


def canonicalize_name(name: str) -> str:
    """Return the normalized project name required for reliable matching."""

    return re.sub(r"[-_.]+", "-", name).lower()


def _parse_requirement(raw: str, source: SourceLocation, kind: str) -> tuple[Dependency | None, Diagnostic | None]:
    try:
        req = Requirement(raw)
    except InvalidRequirement as exc:
        return None, Diagnostic("unsupported-syntax", f"unsupported requirement {raw!r}: {exc}", source)
    if req.url is not None:
        return None, Diagnostic(
            "unsupported-syntax",
            "direct URL and VCS requirements are outside the supported bounded subset",
            source,
        )
    if not _NAME.fullmatch(req.name):
        return None, Diagnostic("unsupported-syntax", f"unsupported project name {req.name!r}", source)
    specifier = str(req.specifier)
    try:
        SpecifierSet(specifier)
    except InvalidSpecifier as exc:
        return None, Diagnostic("unsupported-syntax", f"invalid version specifier: {exc}", source)
    marker = str(req.marker) if req.marker is not None else None
    return (
        Dependency(
            canonicalize_name(req.name),
            specifier,
            tuple(sorted(canonicalize_name(extra) for extra in req.extras)),
            marker,
            source,
            raw,
            kind,
        ),
        None,
    )


def parse_pyproject(path: str | Path) -> tuple[list[Dependency], list[Diagnostic]]:
    """Read PEP 621 ``project.dependencies`` and ``optional-dependencies``.

    Dependency values must be arrays of PEP 508 strings. Any dynamic metadata,
    arbitrary tables, or malformed TOML produces a clear diagnostic instead
    of invoking project code or guessing its meaning.
    """

    file = Path(path)
    try:
        with file.open("rb") as stream:
            data = tomllib.load(stream)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        return [], [Diagnostic("invalid-pyproject", str(exc), SourceLocation(str(file)))]

    result: list[Dependency] = []
    diagnostics: list[Diagnostic] = []
    project = data.get("project", {})
    if not isinstance(project, dict):
        return [], [Diagnostic("unsupported-syntax", "[project] must be a table", SourceLocation(str(file), section="project"))]
    dynamic = project.get("dynamic", [])
    if isinstance(dynamic, list) and any(item in {"dependencies", "optional-dependencies"} for item in dynamic):
        diagnostics.append(
            Diagnostic(
                "unsupported-syntax",
                "dynamic dependencies cannot be resolved without executing build metadata",
                SourceLocation(str(file), section="project.dynamic"),
            )
        )

    def add_array(values: object, section: str, kind: str) -> None:
        if not isinstance(values, list):
            diagnostics.append(Diagnostic("unsupported-syntax", "dependency declarations must be arrays of strings", SourceLocation(str(file), section=section)))
            return
        for raw in values:
            # tomllib does not expose token positions; report the exact TOML
            # key rather than inventing a misleading source line number.
            source = SourceLocation(str(file), section=section)
            if not isinstance(raw, str):
                diagnostics.append(Diagnostic("unsupported-syntax", "dependency entries must be PEP 508 strings", source))
                continue
            dependency, issue = _parse_requirement(raw, source, kind)
            if issue:
                diagnostics.append(issue)
            elif dependency:
                result.append(dependency)

    if "dependencies" in project:
        add_array(project["dependencies"], "project.dependencies", "dependency")
    optional = project.get("optional-dependencies", {})
    if not isinstance(optional, dict):
        diagnostics.append(Diagnostic("unsupported-syntax", "optional-dependencies must be a table of arrays", SourceLocation(str(file), section="project.optional-dependencies")))
    else:
        for extra, values in optional.items():
            if not isinstance(extra, str) or not _NAME.fullmatch(extra):
                diagnostics.append(Diagnostic("unsupported-syntax", f"invalid extra name {extra!r}", SourceLocation(str(file), section="project.optional-dependencies")))
                continue
            before = len(result)
            add_array(values, f"project.optional-dependencies.{extra}", "optional-dependency")
            # PEP 621 optional-dependencies are selected by the extra, rather
            # than being silently treated as always active.
            for index in range(before, len(result)):
                item = result[index]
                result[index] = Dependency(
                    item.name, item.specifier, item.extras, item.marker,
                    item.source, item.raw, f"extra:{canonicalize_name(extra)}",
                )
    return result, diagnostics


def parse_project(path: str | Path) -> list[Dependency]:
    """Strict PEP 621 parser entry point used by the analyzer."""

    dependencies, diagnostics = parse_pyproject(path)
    if diagnostics:
        raise UnsupportedSyntax(diagnostics[0])
    return dependencies


def parse_constraints(path: str | Path) -> tuple[list[Dependency], list[Diagnostic]]:
    """Parse a bounded pip constraints file (one PEP 508 pin/range per line).

    Blank lines and comments are ignored. Includes, options, hashes, and
    continuation syntax are explicitly unsupported so results remain local
    and deterministic.
    """

    file = Path(path)
    try:
        lines = file.read_text(encoding="utf-8").splitlines()
    except OSError as exc:
        return [], [Diagnostic("invalid-constraints", str(exc), SourceLocation(str(file)))]
    result: list[Dependency] = []
    diagnostics: list[Diagnostic] = []
    for line_number, text in enumerate(lines, 1):
        stripped = text.strip()
        if not stripped or stripped.startswith("#"):
            continue
        source = SourceLocation(str(file), line_number, "constraints")
        if stripped.startswith(("-", "\\")) or "\\" in stripped:
            diagnostics.append(Diagnostic("unsupported-syntax", "constraint options, includes, and continuations are unsupported", source))
            continue
        # Hash comments are not part of the accepted syntax; they can conceal
        # unsupported pip options and therefore need an explicit report.
        raw = stripped
        dependency, issue = _parse_requirement(raw, source, "constraint")
        if issue:
            diagnostics.append(issue)
        elif dependency:
            result.append(dependency)
    return result, diagnostics
