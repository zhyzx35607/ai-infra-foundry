"""Module resolution, dependency graph construction, and incremental invalidation."""

from __future__ import annotations

import hashlib
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from .scanner import ImportRef, scan


@dataclass(frozen=True)
class ResolverConfig:
    roots: tuple[Path, ...]
    namespace_packages: bool = True
    ambiguous: str = "diagnose"
    max_file_bytes: int = 1_000_000
    max_files: int = 10_000
    excludes: tuple[str, ...] = ()


@dataclass
class ModuleRecord:
    path: str
    module: str
    is_package: bool
    digest: str
    imports: tuple[ImportRef, ...]


class ImportGraph:
    def __init__(self, config: ResolverConfig):
        if config.ambiguous not in {"diagnose", "first"}:
            raise ValueError("ambiguous must be 'diagnose' or 'first'")
        self.config = ResolverConfig(
            tuple(Path(p).resolve() for p in config.roots),
            config.namespace_packages,
            config.ambiguous,
            config.max_file_bytes,
            config.max_files,
            config.excludes,
        )
        self.records: dict[str, ModuleRecord] = {}
        self.edges: dict[str, set[str]] = {}
        self.diagnostics: list[dict[str, Any]] = []
        self.scanned_paths: list[str] = []

    def build(self) -> None:
        paths = sorted({p.resolve() for root in self.config.roots for p in root.rglob("*.py")
                        if not any(part.startswith(".") for part in p.relative_to(root).parts)
                        and not self._excluded(p)})
        if len(paths) > self.config.max_files:
            self.diagnostics = [{"source": str(path), "line": 1, "column": 0,
                                 "end_line": 1, "end_column": 0, "import": "",
                                 "code": "file-limit", "message": f"input has {len(paths)} Python files; limit is {self.config.max_files}"}
                                for path in paths[self.config.max_files:]]
            paths = paths[: self.config.max_files]
        self.update(paths, prune=True)

    def update(self, changed: list[Path], prune: bool = False) -> set[str]:
        """Rescan changed paths, refresh resolution edges, return reverse invalidation set."""
        before = self.reverse_closure({str(p.resolve()) for p in changed})
        self.scanned_paths = []
        for raw_path in changed:
            path = raw_path.resolve()
            key = str(path)
            if not path.exists():
                self.records.pop(key, None)
                continue
            if path.suffix != ".py" or self._excluded(path):
                continue
            if path.stat().st_size > self.config.max_file_bytes:
                self._safe_diagnostic(key, "input-too-large", f"file exceeds {self.config.max_file_bytes} bytes")
                continue
            try:
                module = self._module_name(path)
                imports = scan(path, module)
                digest = hashlib.sha256(path.read_bytes()).hexdigest()
            except (OSError, UnicodeError, SyntaxError, ValueError) as error:
                self._safe_diagnostic(key, "parse-error", str(error))
                continue
            self.records[key] = ModuleRecord(
                key, module, path.name == "__init__.py", digest, imports
            )
            self.scanned_paths.append(key)
        if prune:
            current = {str(p.resolve()) for root in self.config.roots for p in root.rglob("*.py")}
            for key in self.records.keys() - current:
                self.records.pop(key, None)
        limit_diagnostics = [d for d in self.diagnostics if d["code"] in {"input-too-large", "parse-error", "file-limit"}]
        self._resolve_all()
        self.diagnostics.extend(limit_diagnostics)
        after = self.reverse_closure({str(p.resolve()) for p in changed})
        return before | after

    def reverse_closure(self, seeds: set[str]) -> set[str]:
        reverse: dict[str, set[str]] = {}
        for source, targets in self.edges.items():
            for target in targets:
                reverse.setdefault(target, set()).add(source)
        reached = set(seeds)
        todo = list(seeds)
        while todo:
            for dependent in reverse.get(todo.pop(), ()):
                if dependent not in reached:
                    reached.add(dependent)
                    todo.append(dependent)
        return reached

    def _module_name(self, path: Path) -> str:
        candidates: list[tuple[int, str]] = []
        for root in self.config.roots:
            try:
                relative = path.relative_to(root)
            except ValueError:
                continue
            parts = list(relative.with_suffix("").parts)
            if parts[-1] == "__init__":
                parts.pop()
            candidates.append((len(root.parts), ".".join(parts)))
        return max(candidates)[1]

    def _excluded(self, path: Path) -> bool:
        relative_paths = []
        for root in self.config.roots:
            try:
                relative_paths.append(path.resolve().relative_to(root).as_posix())
            except ValueError:
                continue
        return any(Path(value).match(pattern) for value in relative_paths for pattern in self.config.excludes)

    def _safe_diagnostic(self, source: str, code: str, message: str) -> None:
        self.diagnostics.append({"source": source, "line": 1, "column": 0, "end_line": 1,
                                 "end_column": 0, "import": "", "code": code, "message": message})

    def _resolve_all(self) -> None:
        modules: dict[str, list[str]] = {}
        for key, record in self.records.items():
            modules.setdefault(record.module, []).append(key)
        self.edges = {key: set() for key in self.records}
        self.diagnostics = []
        for key, record in self.records.items():
            for ref in record.imports:
                if ref.kind == "dynamic" and not ref.module:
                    self._diagnose(
                        key,
                        ref,
                        "dynamic-unresolved",
                        "dynamic import target is not a string literal",
                    )
                    continue
                target_module = self._absolute_module(record.module, record.is_package, ref)
                if target_module is None:
                    self._diagnose(
                        key,
                        ref,
                        "relative-unresolved",
                        "relative import traverses beyond package root",
                    )
                    continue
                targets = self._lookup(target_module, ref, modules, key)
                self.edges[key].update(targets)
                if not targets:
                    self._diagnose(key, ref, "unresolved", f"no local module for {target_module!r}")

    @staticmethod
    def _absolute_module(current: str, is_package: bool, ref: ImportRef) -> str | None:
        if not ref.level:
            return ref.module
        package = current if is_package else current.rpartition(".")[0]
        parts = package.split(".") if package else []
        if ref.level > len(parts) + 1:
            return None
        base = parts[: len(parts) - ref.level + 1]
        return ".".join(base + ([ref.module] if ref.module else []))

    def _lookup(
        self, module: str, ref: ImportRef, modules: dict[str, list[str]], source: str
    ) -> set[str]:
        names = [module]
        if ref.kind == "from":
            names.extend(f"{module}.{name}" for name in ref.names if name != "*")
        results = sorted({path for name in names for path in modules.get(name, [])})
        if len(results) > 1:
            self._diagnose(source, ref, "ambiguous", f"{module!r} resolves to {results}")
            return {results[0]} if self.config.ambiguous == "first" else set()
        if self.config.namespace_packages:
            # Namespace directories are represented by modules beneath them.
            parts = module.split(".")
            for index in range(len(parts), 0, -1):
                namespace = ".".join(parts[:index])
                prefix = namespace + "."
                children = sorted(
                    {
                        path
                        for name, paths in modules.items()
                        if name.startswith(prefix)
                        for path in paths
                    }
                )
                if children:
                    self._diagnose(
                        source,
                        ref,
                        "namespace-package",
                        f"{namespace!r} is an implicit namespace package",
                    )
                    suffix = ".".join(parts[index:])
                    if results:
                        return set(results)
                    return {
                        path
                        for name, paths in modules.items()
                        if name == namespace or name.startswith(namespace + ".")
                        for path in paths
                        if not suffix or name.endswith(suffix)
                    }
        return set(results)

    def _diagnose(self, source: str, ref: ImportRef, code: str, message: str) -> None:
        self.diagnostics.append(
            {
                "source": source,
                "line": ref.line,
                "column": ref.column,
                "end_line": ref.end_line,
                "end_column": ref.end_column,
                "import": ref.module,
                "code": code,
                "message": message,
            }
        )

    def summary(self) -> dict[str, Any]:
        cycles = self.cycles()
        return {
            "modules": len(self.records),
            "edges": sum(map(len, self.edges.values())),
            "files": sorted(self.records),
            "dependencies": {k: sorted(v) for k, v in sorted(self.edges.items())},
            "diagnostics": sorted(
                self.diagnostics, key=lambda d: (str(d["source"]), int(d["line"]))
            ),
            "scanned": self.scanned_paths,
            "cycles": cycles,
            "cycle_paths": [self.shortest_cycle(component) for component in cycles],
            "import_chains": self.import_chains(cycles),
            "imports": {key: [{"module": ref.module, "kind": ref.kind, "scope": ref.scope,
                               "guard": ref.guard, "line": ref.line}
                        for ref in record.imports] for key, record in sorted(self.records.items())},
        }

    def shortest_cycle(self, component: list[str]) -> list[str]:
        """Find the shortest directed cycle in an SCC; ties are lexicographic."""
        members = set(component)
        best: list[str] | None = None
        from collections import deque
        for start in sorted(members):
            queue = deque([(start, [start])])
            shortest: int | None = None
            while queue:
                node, path = queue.popleft()
                if shortest is not None and len(path) > shortest:
                    continue
                for target in sorted(self.edges.get(node, ()) & members):
                    if target == start:
                        candidate = path + [start]
                        if best is None or (len(candidate), candidate) < (len(best), best):
                            best, shortest = candidate, len(path)
                    elif target not in path:
                        queue.append((target, path + [target]))
        return best or []

    def import_chains(self, components: list[list[str]]) -> list[dict[str, Any]]:
        chains = []
        for component in components:
            members = set(component)
            for source in sorted(members):
                for ref in self.records[source].imports:
                    for target in sorted(self.edges[source] & members):
                        chains.append({"source": source, "target": target, "line": ref.line,
                                       "guard": ref.guard, "scope": ref.scope})
        return chains

    def cycles(self) -> list[list[str]]:
        """Return deterministic strongly connected components containing a cycle."""
        index = 0
        indexes: dict[str, int] = {}
        lowlinks: dict[str, int] = {}
        stack: list[str] = []
        on_stack: set[str] = set()
        components: list[list[str]] = []

        def visit(node: str) -> None:
            nonlocal index
            indexes[node] = lowlinks[node] = index
            index += 1
            stack.append(node)
            on_stack.add(node)
            for target in sorted(self.edges.get(node, ())):
                if target not in indexes:
                    visit(target)
                    lowlinks[node] = min(lowlinks[node], lowlinks[target])
                elif target in on_stack:
                    lowlinks[node] = min(lowlinks[node], indexes[target])
            if lowlinks[node] == indexes[node]:
                component = []
                while True:
                    member = stack.pop()
                    on_stack.remove(member)
                    component.append(member)
                    if member == node:
                        break
                if len(component) > 1 or node in self.edges.get(node, set()):
                    components.append(sorted(component))

        for node in sorted(self.edges):
            if node not in indexes:
                visit(node)
        return sorted(components)
