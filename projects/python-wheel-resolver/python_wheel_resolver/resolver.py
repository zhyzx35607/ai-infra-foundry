"""Bounded PEP 440-like constraint and wheel tag resolver; never imports distributions."""

from __future__ import annotations

import re
from dataclasses import dataclass
from functools import total_ordering


class ResolutionError(ValueError):
    """Invalid metadata, environment, or supported constraint syntax."""


@total_ordering
@dataclass(frozen=True)
class Version:
    parts: tuple[int, ...]

    @classmethod
    def parse(cls, value: str) -> Version:
        if not re.fullmatch(r"\d+(?:\.\d+)*(?:\.post\d+)?", value):
            raise ResolutionError(f"unsupported version {value!r}; use numeric dot versions")
        post = re.search(r"\.post(\d+)$", value)
        base = value[: post.start()] if post else value
        return cls(tuple(map(int, base.split("."))) + ((int(post.group(1)),) if post else ()))

    def _norm(self) -> tuple[int, ...]:
        return self.parts + (0,) * (8 - len(self.parts))

    def __eq__(self, other: object) -> bool:
        return isinstance(other, Version) and self._norm() == other._norm()

    def __lt__(self, other: Version) -> bool:
        return self._norm() < other._norm()


def satisfies(version: str, specifier: str) -> bool:
    """Support comma-separated ==, !=, <, <=, >, >=, ~= and wildcard ==/!=."""
    actual = Version.parse(version)
    for raw in filter(None, (part.strip() for part in specifier.split(","))):
        match = re.fullmatch(r"(===|==|!=|<=|>=|<|>|~=)\s*(\d+(?:\.\d+)*(?:\.post\d+)?|\d+(?:\.\d+)*\.\*)", raw)
        if not match:
            raise ResolutionError(f"unsupported version specifier {raw!r}")
        op, wanted = match.groups()
        wildcard = wanted.endswith(".*")
        if wildcard:
            prefix = tuple(map(int, wanted[:-2].split(".")))
            equal = actual.parts[: len(prefix)] == prefix
            ok = equal if op == "==" else not equal
        else:
            target = Version.parse(wanted)
            ok = {"==": actual == target, "===": actual == target, "!=": actual != target,
                  "<": actual < target, "<=": actual <= target, ">": actual > target,
                  ">=": actual >= target}.get(op, False)
            if op == "~=":
                prefix = target.parts[:-1]
                ok = actual >= target and actual.parts[:len(prefix)] == prefix
        if not ok:
            return False
    return True


def _tags(filename: str) -> set[tuple[str, str, str]]:
    if not filename.endswith(".whl"):
        raise ResolutionError(f"artifact is not a wheel: {filename}")
    pieces = filename[:-4].split("-")
    if len(pieces) < 5:
        raise ResolutionError(f"malformed wheel filename: {filename}")
    py, abi, platform = pieces[-3:]
    return {(p, a, pl) for p in py.split(".") for a in abi.split(".") for pl in platform.split(".")}


def _rank(filename: str, env: dict) -> tuple[int, int, int] | None:
    supported = env.get("supported_tags")
    if supported is None:
        py = env["python"]
        impl = env.get("implementation", "cp")
        abi = env.get("abi", f"{impl}{py.replace('.', '')}")
        platform = env["platform"]
        supported = [(f"{impl}{py.replace('.', '')}", abi, platform),
                     (f"py{py.replace('.', '')}", "none", platform),
                     ("py3", "none", "any"), ("py2.py3", "none", "any")]
    order = {tuple(tag): i for i, tag in enumerate(supported)}
    matches = [order[t] for t in _tags(filename) if t in order]
    return (min(matches), 0, 0) if matches else None


def resolve(metadata: dict) -> dict:
    """Resolve package records shaped as {environment, packages:[{name,versions:[...]}]}.

    Version entries contain version, wheels (filenames), and optional dependencies
    mapping dependency name to a version specifier. Picks highest compatible version.
    """
    env = metadata.get("environment", {})
    for key in ("python", "platform"):
        if key not in env:
            raise ResolutionError(f"environment.{key} is required")
    packages = {p["name"].lower().replace("_", "-"): p for p in metadata.get("packages", [])}
    roots = metadata.get("requirements", {})
    constraints: dict[str, list[tuple[str, str]]] = {}
    for name, spec in roots.items():
        constraints.setdefault(name.lower().replace("_", "-"), []).append((spec, name))
    selected, rejected, paths = {}, {}, {}
    pending = sorted(constraints)
    while pending:
        name = pending.pop(0)
        if name in selected:
            continue
        pkg = packages.get(name)
        if pkg is None:
            raise ResolutionError(f"conflict path {' -> '.join(paths.get(name, [name]))}: package metadata missing")
        viable, reasons = [], []
        for release in pkg.get("versions", []):
            version = release.get("version", "")
            fails = [f"version {version} violates {spec} from {origin}" for spec, origin in constraints[name]
                     if not satisfies(version, spec)]
            ranked = [(r, w) for w in release.get("wheels", []) if (r := _rank(w, env)) is not None]
            if not ranked:
                fails.append("no wheel tag matches target interpreter, ABI, and platform")
            if fails:
                reasons.append({"version": version, "reasons": fails})
            else:
                best_rank = min(r[0] for r, _ in ranked)
                viable.append((Version.parse(version), release, best_rank,
                               min(w for r, w in ranked if r[0] == best_rank)))
        if not viable:
            chain = " -> ".join(paths.get(name, [name]))
            raise ResolutionError(f"conflict path {chain}: no compatible candidate; rejected={reasons}")
        _, release, _, wheel = max(viable, key=lambda item: (item[0], -item[2], item[3]))
        selected[name] = {"version": release["version"], "wheel": wheel}
        rejected[name] = reasons
        for dep, spec in sorted(release.get("dependencies", {}).items()):
            dep = dep.lower().replace("_", "-")
            constraints.setdefault(dep, []).append((spec, name))
            paths.setdefault(dep, paths.get(name, [name]) + [dep])
            if dep in selected and not satisfies(selected[dep]["version"], spec):
                raise ResolutionError(f"conflict path {' -> '.join(paths[dep])}: {selected[dep]['version']} violates {spec}")
            if dep not in selected and dep not in pending:
                pending.append(dep)
        pending.sort()
    return {"schema": 1, "environment": env, "packages": selected, "rejected": rejected}
