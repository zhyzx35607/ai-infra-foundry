"""Module resolution, dependency graph construction, and incremental invalidation."""

from __future__ import annotations

import hashlib
import os
from collections.abc import Iterable, Iterator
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
    """Build a deterministic local-import graph without importing source modules."""

    def __init__(self, config: ResolverConfig):
        if config.ambiguous not in {"diagnose", "first"}:
            raise ValueError("ambiguous must be 'diagnose' or 'first'")
        if config.max_file_bytes < 0:
            raise ValueError("max_file_bytes must be non-negative")
        if config.max_files < 1:
            raise ValueError("max_files must be positive")
        self.config = ResolverConfig(
            tuple(sorted({Path(root).resolve() for root in config.roots})),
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
        """Discover and analyze a bounded set of Python files under configured roots."""
        self.records.clear()
        paths, discovery_diagnostics = self._discover_paths()
        self.update(paths)
        self.diagnostics.extend(discovery_diagnostics)
        self._sort_diagnostics()

    def update(self, changed: Iterable[Path], prune: bool = False) -> set[str]:
        """Rescan changed files and return the old/new reverse impact closure."""
        changed_paths = sorted(
            {Path(path).resolve() for path in changed},
            key=lambda path: (str(path) not in self.records, str(path)),
        )
        changed_keys = {str(path) for path in changed_paths}
        before = self.reverse_closure(changed_keys)
        self.scanned_paths = []
        input_diagnostics: list[dict[str, Any]] = []

        for path in changed_paths:
            key = str(path)
            if not path.exists():
                self.records.pop(key, None)
                continue
            if not self._inside_roots(path):
                input_diagnostics.append(
                    self._file_diagnostic(key, "input-outside-roots", "file is outside configured roots")
                )
                continue
            if not self._eligible(path):
                self.records.pop(key, None)
                continue
            if key not in self.records and len(self.records) >= self.config.max_files:
                input_diagnostics.append(
                    self._file_diagnostic(
                        key,
                        "file-limit",
                        f"update would exceed the limit of {self.config.max_files} Python files",
                    )
                )
                continue
            try:
                size = path.stat().st_size
                if size > self.config.max_file_bytes:
                    raise _InputError(
                        "input-too-large",
                        f"file exceeds {self.config.max_file_bytes} bytes",
                    )
                module = self._module_name(path)
                imports = scan(path, module)
                digest = hashlib.sha256(path.read_bytes()).hexdigest()
            except _InputError as error:
                self.records.pop(key, None)
                input_diagnostics.append(self._file_diagnostic(key, error.code, str(error)))
            except (OSError, UnicodeError, SyntaxError, ValueError) as error:
                self.records.pop(key, None)
                input_diagnostics.append(self._file_diagnostic(key, "parse-error", str(error)))
            else:
                self.records[key] = ModuleRecord(
                    key, module, path.name == "__init__.py", digest, imports
                )
                self.scanned_paths.append(key)

        if prune:
            current_paths, _ = self._discover_paths()
            current = {str(path) for path in current_paths}
            for key in self.records.keys() - current:
                self.records.pop(key, None)

        self._resolve_all()
        self.diagnostics.extend(input_diagnostics)
        self._sort_diagnostics()
        after = self.reverse_closure(changed_keys)
        return before | after

    def reverse_closure(self, seeds: set[str]) -> set[str]:
        """Return the seeds and every transitive dependent source file."""
        reverse: dict[str, set[str]] = {}
        for source, targets in self.edges.items():
            for target in targets:
                reverse.setdefault(target, set()).add(source)
        reached = set(seeds)
        todo = sorted(seeds, reverse=True)
        while todo:
            for dependent in sorted(reverse.get(todo.pop(), ())):
                if dependent not in reached:
                    reached.add(dependent)
                    todo.append(dependent)
        return reached

    def strongly_connected_components(self) -> list[list[str]]:
        """Return all SCCs using iterative Kosaraju traversal."""
        nodes = set(self.edges)
        for targets in self.edges.values():
            nodes.update(targets)

        visited: set[str] = set()
        finished: list[str] = []
        for root in sorted(nodes):
            if root in visited:
                continue
            visited.add(root)
            traversal: list[tuple[str, Iterator[str]]] = [
                (root, iter(sorted(self.edges.get(root, ()))))
            ]
            while traversal:
                node, children = traversal[-1]
                target = next(children, None)
                if target is None:
                    finished.append(node)
                    traversal.pop()
                elif target not in visited:
                    visited.add(target)
                    traversal.append((target, iter(sorted(self.edges.get(target, ())))))

        reverse: dict[str, set[str]] = {node: set() for node in nodes}
        for source, targets in self.edges.items():
            for target in targets:
                reverse.setdefault(target, set()).add(source)

        assigned: set[str] = set()
        components: list[list[str]] = []
        for root in reversed(finished):
            if root in assigned:
                continue
            component: list[str] = []
            pending = [root]
            assigned.add(root)
            while pending:
                node = pending.pop()
                component.append(node)
                for source in sorted(reverse.get(node, ()), reverse=True):
                    if source not in assigned:
                        assigned.add(source)
                        pending.append(source)
            components.append(sorted(component))
        return sorted(components)

    def cycles(self) -> list[list[str]]:
        """Return deterministic strongly connected components containing a cycle."""
        return [
            component
            for component in self.strongly_connected_components()
            if len(component) > 1
            or component[0] in self.edges.get(component[0], set())
        ]

    def summary(self) -> dict[str, Any]:
        return {
            "modules": len(self.records),
            "edges": sum(map(len, self.edges.values())),
            "files": sorted(self.records),
            "dependencies": {key: sorted(value) for key, value in sorted(self.edges.items())},
            "diagnostics": sorted(self.diagnostics, key=self._diagnostic_key),
            "scanned": sorted(self.scanned_paths),
            "components": self.strongly_connected_components(),
            "cycles": self.cycles(),
        }

    def _discover_paths(self) -> tuple[list[Path], list[dict[str, Any]]]:
        """Walk roots in stable order and stop once the configured file bound is reached."""
        paths: list[Path] = []
        diagnostics: list[dict[str, Any]] = []
        seen: set[Path] = set()
        reached_limit = False

        for root in self.config.roots:
            if not root.is_dir():
                diagnostics.append(
                    self._file_diagnostic(
                        str(root), "root-not-directory", "source root is not a directory"
                    )
                )
                continue
            for directory, subdirectories, filenames in os.walk(root, followlinks=False):
                subdirectories[:] = sorted(
                    name
                    for name in subdirectories
                    if not name.startswith(".") and not (Path(directory) / name).is_symlink()
                )
                for filename in sorted(filenames):
                    if not filename.endswith(".py") or filename.startswith("."):
                        continue
                    candidate = (Path(directory) / filename).resolve()
                    if candidate in seen or not self._eligible(candidate):
                        continue
                    if len(paths) == self.config.max_files:
                        diagnostics.append(
                            self._file_diagnostic(
                                str(candidate),
                                "file-limit",
                                f"input exceeds the limit of {self.config.max_files} Python files",
                            )
                        )
                        reached_limit = True
                        break
                    seen.add(candidate)
                    paths.append(candidate)
                if reached_limit:
                    break
            if reached_limit:
                break
        return sorted(paths, key=str), diagnostics

    def _module_name(self, path: Path) -> str:
        candidates: list[tuple[int, str, str]] = []
        for root in self.config.roots:
            try:
                relative = path.relative_to(root)
            except ValueError:
                continue
            parts = list(relative.with_suffix("").parts)
            if parts[-1] == "__init__":
                parts.pop()
            candidates.append((len(root.parts), ".".join(parts), str(root)))
        if not candidates:
            raise ValueError(f"file is outside configured roots: {path}")
        return max(candidates)[1]

    def _inside_roots(self, path: Path) -> bool:
        for root in self.config.roots:
            try:
                path.relative_to(root)
                return True
            except ValueError:
                continue
        return False

    def _eligible(self, path: Path) -> bool:
        if path.suffix != ".py" or path.is_symlink():
            return False
        if not self._inside_roots(path):
            return False
        for root in self.config.roots:
            try:
                relative = path.relative_to(root)
            except ValueError:
                continue
            if any(part.startswith(".") for part in relative.parts):
                return False
        return not self._excluded(path)

    def _excluded(self, path: Path) -> bool:
        for root in self.config.roots:
            try:
                relative = path.relative_to(root).as_posix()
            except ValueError:
                continue
            if any(Path(relative).match(pattern) for pattern in self.config.excludes):
                return True
        return False

    def _resolve_all(self) -> None:
        modules: dict[str, list[str]] = {}
        for key, record in sorted(self.records.items()):
            modules.setdefault(record.module, []).append(key)
        for paths in modules.values():
            paths.sort()

        packages = {
            record.module
            for record in self.records.values()
            if record.is_package and record.module
        }
        namespaces: set[str] = set()
        if self.config.namespace_packages:
            for module in modules:
                parts = module.split(".")
                namespaces.update(
                    ".".join(parts[:index])
                    for index in range(1, len(parts))
                    if ".".join(parts[:index]) not in packages
                    and ".".join(parts[:index]) not in modules
                )

        self.edges = {key: set() for key in sorted(self.records)}
        self.diagnostics = []
        for module, paths in sorted(modules.items()):
            if len(paths) > 1:
                for path in paths:
                    self.diagnostics.append(
                        self._file_diagnostic(
                            path,
                            "ambiguous-module",
                            f"module {module!r} is provided by {paths}",
                        )
                    )

        for source, record in sorted(self.records.items()):
            for ref in record.imports:
                if ref.kind == "dynamic" and not ref.module:
                    self._diagnose(
                        source,
                        ref,
                        "dynamic-unresolved",
                        "dynamic import target is not a string literal",
                    )
                    continue
                target_module = self._absolute_module(record.module, record.is_package, ref)
                if target_module is None:
                    self._diagnose(
                        source,
                        ref,
                        "relative-unresolved",
                        "relative import traverses beyond package root",
                    )
                    continue
                self._resolve_import(source, ref, target_module, modules, packages, namespaces)

    def _resolve_import(
        self,
        source: str,
        ref: ImportRef,
        module: str,
        modules: dict[str, list[str]],
        packages: set[str],
        namespaces: set[str],
    ) -> None:
        targets: set[str] = set()
        recognized = False
        namespace_names: set[str] = set()

        if module or ref.kind != "from":
            found, is_known = self._resolve_name(
                module, source, ref, modules, namespaces, namespace_names
            )
            targets.update(found)
            recognized = recognized or is_known

        if ref.kind == "from":
            for name in ref.names:
                if name == "*":
                    continue
                child = f"{module}.{name}" if module else name
                child_targets, child_known = self._resolve_name(
                    child, source, ref, modules, namespaces, namespace_names
                )
                targets.update(child_targets)
                recognized = recognized or child_known

        if not recognized:
            self._diagnose(source, ref, "unresolved", f"no local module for {module!r}")

        for target in tuple(targets):
            target_module = self.records[target].module
            parts = target_module.split(".")
            for index in range(1, len(parts)):
                parent = ".".join(parts[:index])
                if parent in packages:
                    parent_targets, _ = self._resolve_name(
                        parent, source, ref, modules, namespaces, namespace_names
                    )
                    targets.update(parent_targets)
        self.edges[source].update(targets)

    def _resolve_name(
        self,
        module: str,
        source: str,
        ref: ImportRef,
        modules: dict[str, list[str]],
        namespaces: set[str],
        namespace_names: set[str],
    ) -> tuple[set[str], bool]:
        paths = modules.get(module, [])
        module_exists = bool(paths)
        if len(paths) > 1:
            self._diagnose(
                source,
                ref,
                "ambiguous",
                f"{module!r} resolves to {paths}",
            )
            paths = paths[:1] if self.config.ambiguous == "first" else []

        for prefix in self._prefixes(module):
            if prefix in namespaces and prefix not in namespace_names:
                namespace_names.add(prefix)
                self._diagnose(
                    source,
                    ref,
                    "namespace-package",
                    f"{prefix!r} is an implicit namespace package",
                )

        is_namespace = module in namespaces
        return set(paths), module_exists or is_namespace

    @staticmethod
    def _prefixes(module: str) -> tuple[str, ...]:
        parts = module.split(".") if module else []
        return tuple(".".join(parts[:index]) for index in range(1, len(parts) + 1))

    @staticmethod
    def _absolute_module(current: str, is_package: bool, ref: ImportRef) -> str | None:
        if not ref.level:
            return ref.module
        package = current if is_package else current.rpartition(".")[0]
        parts = package.split(".") if package else []
        if ref.level > len(parts):
            return None
        base = parts[: len(parts) - ref.level + 1]
        return ".".join(base + ([ref.module] if ref.module else []))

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

    @staticmethod
    def _file_diagnostic(source: str, code: str, message: str) -> dict[str, Any]:
        return {
            "source": source,
            "line": 1,
            "column": 0,
            "end_line": 1,
            "end_column": 0,
            "import": "",
            "code": code,
            "message": message,
        }

    @staticmethod
    def _diagnostic_key(diagnostic: dict[str, Any]) -> tuple[Any, ...]:
        return (
            str(diagnostic["source"]),
            int(diagnostic["line"]),
            int(diagnostic["column"]),
            int(diagnostic["end_line"]),
            int(diagnostic["end_column"]),
            str(diagnostic["import"]),
            str(diagnostic["code"]),
            str(diagnostic["message"]),
        )

    def _sort_diagnostics(self) -> None:
        unique = {self._diagnostic_key(diagnostic): diagnostic for diagnostic in self.diagnostics}
        self.diagnostics = [unique[key] for key in sorted(unique)]


class _InputError(Exception):
    def __init__(self, code: str, message: str):
        super().__init__(message)
        self.code = code
