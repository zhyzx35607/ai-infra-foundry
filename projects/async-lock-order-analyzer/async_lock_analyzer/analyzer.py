"""Bounded, non-executing analysis of asyncio lock acquisition order."""

from __future__ import annotations

import ast
from collections import defaultdict
from dataclasses import dataclass
from pathlib import Path
from typing import Any

VERSION = 1
MAX_PATHS = 64


@dataclass(frozen=True, order=True)
class Site:
    path: str
    line: int
    function: str

    def as_dict(self) -> dict[str, Any]:
        return {"path": self.path, "line": self.line, "function": self.function}


@dataclass(frozen=True)
class Edge:
    before: str
    after: str
    source: Site
    target: Site
    via: str

    def as_dict(self) -> dict[str, Any]:
        return {"before": self.before, "after": self.after, "source": self.source.as_dict(),
                "target": self.target.as_dict(), "via": self.via}


@dataclass
class FunctionInfo:
    name: str
    node: ast.AsyncFunctionDef
    path: str
    parameters: set[str]


class Analyzer:
    def __init__(self, *, max_files: int = 500, max_bytes: int = 2_000_000,
                 max_depth: int = 8, aliases: dict[str, str] | None = None,
                 exclusions: tuple[str, ...] = ()) -> None:
        if max_files < 1 or max_bytes < 1 or max_depth < 0:
            raise ValueError("limits must be positive (max_depth may be zero)")
        self.max_files, self.max_bytes = max_files, max_bytes
        self.max_depth, self.aliases = max_depth, aliases or {}
        self.exclusions = exclusions
        self.edges: list[Edge] = []
        self.unsupported: list[dict[str, Any]] = []
        self.functions: dict[str, FunctionInfo] = {}
        self.summaries: dict[str, set[tuple[str, str, Site, Site]]] = {}
        self.summary_paths: dict[str, list[tuple[Held, ...]]] = {}
        self._active: set[str] = set()
        self.acquisition_paths: list[dict[str, Any]] = []

    def run(self, paths: list[str | Path]) -> dict[str, Any]:
        files = self._discover(paths)
        for path in files:
            try:
                size = path.stat().st_size
                if size > self.max_bytes:
                    self.unsupported.append({"kind": "file_too_large", "path": str(path),
                                             "detail": f"size {size} exceeds max_bytes={self.max_bytes}"})
                    continue
                source = path.read_text(encoding="utf-8")
                tree = ast.parse(source, filename=str(path))
            except (OSError, UnicodeError, SyntaxError) as exc:
                self.unsupported.append({"kind": "parse_error", "path": str(path), "detail": str(exc)})
                continue
            for node in ast.walk(tree):
                if isinstance(node, ast.AsyncFunctionDef):
                    name = f"{path}:{node.name}"
                    self.functions[name] = FunctionInfo(name, node, str(path),
                                                        {arg.arg for arg in node.args.args + node.args.kwonlyargs})
        for info in sorted(self.functions.values(), key=lambda item: item.name):
            self._summarize(info, 0)
        edges = sorted(set(self.edges), key=lambda e: (e.before, e.after, e.source, e.target, e.via))
        cycles = self._cycles(edges)
        return {"version": VERSION, "files": len(files), "limits": {"max_files": self.max_files,
                "max_bytes": self.max_bytes, "max_depth": self.max_depth}, "edges": [edge.as_dict() for edge in edges],
                "acquisition_paths": sorted(self.acquisition_paths, key=lambda p: (p["function"], p["locks"])),
                "cycles": cycles, "unsupported": sorted(self.unsupported,
                    key=lambda x: (x.get("path", ""), x.get("line", 0), x["kind"], x.get("detail", "")))}

    def _discover(self, paths: list[str | Path]) -> list[Path]:
        discovered: set[Path] = set()
        limit_reported = False
        for raw in paths:
            path = Path(raw)
            candidates = [path] if path.is_file() else sorted(path.rglob("*.py")) if path.is_dir() else []
            for candidate in candidates:
                resolved = candidate.resolve()
                normalized = str(candidate)
                if any(exclusion in normalized for exclusion in self.exclusions):
                    continue
                if candidate.suffix == ".py":
                    if resolved in discovered:
                        continue
                    if len(discovered) >= self.max_files:
                        if not limit_reported:
                            self.unsupported.append({"kind": "file_limit", "path": normalized,
                                "detail": f"additional Python files omitted; max_files={self.max_files}"})
                            limit_reported = True
                        continue
                    discovered.add(resolved)
        return sorted(discovered)

    def _summarize(self, info: FunctionInfo, depth: int = 0) -> set[tuple[str, str, Site, Site]]:
        if info.name in self.summaries:
            return self.summaries[info.name]
        if depth > self.max_depth:
            self.unsupported.append({"kind": "call_depth_limit", "path": info.path,
                "line": info.node.lineno, "function": info.node.name,
                "detail": f"call depth exceeds max_depth={self.max_depth}"})
            return set()
        if info.name in self._active:
            return set()
        self._active.add(info.name)
        paths = _Flow(self, info, depth).block(info.node.body, [()])
        self._active.remove(info.name)
        self.summary_paths[info.name] = paths[:MAX_PATHS]
        summary = {(a.lock, b.lock, a.site, b.site) for path in paths for a, b in _pairs(path)}
        for path in paths:
            if path:
                self.acquisition_paths.append({"path": info.path, "function": info.node.name,
                    "locks": [held.lock for held in path], "sites": [held.site.as_dict() for held in path]})
        self.summaries[info.name] = summary
        return summary

    def _cycles(self, edges: list[Edge]) -> list[dict[str, Any]]:
        graph: dict[str, set[str]] = defaultdict(set)
        for edge in edges:
            graph[edge.before].add(edge.after)
            graph.setdefault(edge.after, set())
        components = _tarjan(graph)
        output = []
        for component in components:
            if len(component) == 1 and component[0] not in graph[component[0]]:
                continue
            members = set(component)
            selected = [e for e in edges if e.before in members and e.after in members]
            output.append({"locks": component, "confidence": "possible", "edges": [e.as_dict() for e in selected],
                           "paths": sorted({f"{e.source.function}: {e.before} -> {e.after} ({e.via})"
                                            for e in selected}),
                           "explanation": "These lock-order edges form a strongly connected component; "
                                          "opposing acquisition orders may deadlock."})
        return sorted(output, key=lambda c: c["locks"])


@dataclass(frozen=True)
class Held:
    lock: str
    site: Site


class _Flow:
    def __init__(self, analyzer: Analyzer, info: FunctionInfo, depth: int = 0) -> None:
        self.analyzer, self.info, self.depth = analyzer, info, depth
        self.aliases = dict(analyzer.aliases)
        self._unknown_aliases: set[str] = set()

    def block(self, statements: list[ast.stmt], paths: list[tuple[Held, ...]]) -> list[tuple[Held, ...]]:
        current = paths
        for stmt in statements:
            if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
                continue
            if isinstance(stmt, ast.If):
                branches = self.block(stmt.body, current) + self.block(stmt.orelse, current)
                current = _bounded(branches)
                continue
            if isinstance(stmt, (ast.For, ast.AsyncFor, ast.While)):
                self.dynamic(stmt, "loop execution is path-dependent")
                current = _bounded(current + self.block(stmt.body, current))
                continue
            if isinstance(stmt, ast.Try):
                branches = self.block(stmt.body, current)
                branches.extend(path for handler in stmt.handlers for path in self.block(handler.body, current))
                current = self.block(stmt.finalbody, _bounded(branches))
                continue
            next_paths = []
            for held in current:
                if isinstance(stmt, ast.Assign):
                    self._assign_aliases(stmt)
                if isinstance(stmt, ast.AsyncWith):
                    acquired = held
                    for item in stmt.items:
                        lock = self.lock_name(item.context_expr)
                        if lock is None:
                            self.dynamic(item.context_expr)
                            acquired = ()
                        else:
                            if _name(item.context_expr) in self._unknown_aliases:
                                self.dynamic(item.context_expr, "lock expression has an unresolved assignment alias")
                            site = self.site(item.context_expr)
                            self.add_edges(acquired, Held(lock, site), "async_with")
                            acquired += (Held(lock, site),)
                    next_paths.extend(self.block(stmt.body, [acquired]))
                elif isinstance(stmt, ast.With):
                    self.dynamic(stmt)
                    next_paths.append(())
                elif isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Await) and isinstance(stmt.value.value, ast.Call):
                    call = stmt.value.value
                    if _is_acquire(call.func):
                        lock = self.lock_name(call.func.value)
                        if lock:
                            site = self.site(call)
                            self.add_edges(held, Held(lock, site), "acquire")
                            next_paths.append(held + (Held(lock, site),))
                        else:
                            self.dynamic(call)
                            next_paths.append(())
                    else:
                        updated = self.call(call, held)
                        if updated == [held] and not _name(call.func):
                            self.dynamic(call, "dynamic awaited call may acquire a lock")
                            updated = [()]
                        next_paths.extend(updated)
                elif isinstance(stmt, ast.Assign) and isinstance(stmt.value, ast.Await) and isinstance(stmt.value.value, ast.Call):
                    call = stmt.value.value
                    if _is_acquire(call.func):
                        self.dynamic(call, "acquire result is assigned dynamically")
                        next_paths.append(())
                    else:
                        next_paths.extend(self.call(call, held))
                else:
                    for child in ast.walk(stmt):
                        if isinstance(child, ast.Call) and _is_acquire(child.func):
                            self.dynamic(child, "acquisition is nested in unsupported expression")
                            held = ()
                            break
                    next_paths.append(held)
            current = _bounded(next_paths)
        return current

    def call(self, call: ast.Call, held: tuple[Held, ...]) -> list[tuple[Held, ...]]:
        target = _name(call.func)
        matches = [f for name, f in self.analyzer.functions.items()
                   if target and name.endswith(":" + target)]
        if len(matches) > 1:
            self.dynamic(call, f"ambiguous helper call {target}; {len(matches)} definitions match")
            return [held]
        info = matches[0] if matches else None
        if info is None:
            self.dynamic(call, f"unresolved call {target or '<dynamic>'} may acquire a lock")
            return [held]
        if info.name == self.info.name:
            self.dynamic(call, f"recursive helper call {target} is summarized conservatively")
            return [held]
        if self.depth >= self.analyzer.max_depth:
            self.analyzer.unsupported.append({"kind": "call_depth_limit", "path": self.info.path,
                "line": getattr(call, "lineno", 0), "function": self.info.node.name,
                "detail": f"call depth limit max_depth={self.analyzer.max_depth} reached"})
            return [held]
        summary = self.analyzer._summarize(info, self.depth + 1)
        mapping = {param: self.lock_name(arg) for param, arg in zip(info.node.args.args, call.args)}
        for before, after, src, dst in summary:
            left, right = mapping.get(before, before), mapping.get(after, after)
            if left and right and not left.startswith("lock@") and not right.startswith("lock@"):
                self.analyzer.edges.append(Edge(left, right, src, dst, f"helper:{target}"))
                self.add_edges(held, Held(left, src), f"helper:{target}")
        mapping = {param: self.lock_name(arg) for param, arg in zip(info.node.args.args, call.args)}
        expanded = []
        for path in self.analyzer.summary_paths.get(info.name, []):
            mapped = tuple(Held(mapping.get(item.lock, item.lock) or item.lock, item.site) for item in path)
            if mapped:
                self.add_edges(held, mapped[0], f"helper:{target}")
                self.analyzer.acquisition_paths.append({"path": info.path, "function": f"{self.info.node.name} -> {target}",
                    "locks": [item.lock for item in held + mapped], "sites": [item.site.as_dict() for item in held + mapped]})
                expanded.append(held + mapped)
        return expanded or [held]

    def _assign_aliases(self, stmt: ast.Assign) -> None:
        value = stmt.value
        for target in stmt.targets:
            if not isinstance(target, ast.Name):
                continue
            if isinstance(value, ast.Name):
                self.aliases[target.id] = self.aliases.get(value.id, value.id)
            elif isinstance(value, ast.Call) and _is_lock_constructor(value.func):
                self.aliases[target.id] = self.lock_identity(value)
            else:
                self.aliases.pop(target.id, None)
                self._unknown_aliases.add(target.id)

    def add_edges(self, held: tuple[Held, ...], new: Held, via: str) -> None:
        for previous in held:
            if previous.lock != new.lock:
                self.analyzer.edges.append(Edge(previous.lock, new.lock, previous.site, new.site, via))

    def lock_name(self, expr: ast.expr) -> str | None:
        if isinstance(expr, ast.Call) and _is_lock_constructor(expr.func):
            return self.lock_identity(expr)
        name = _name(expr)
        if not name:
            return None
        resolved = self.aliases.get(name, name)
        return self.analyzer.aliases.get(resolved, resolved)

    def lock_identity(self, node: ast.AST) -> str:
        return f"lock@{self.info.path}:{self.info.node.name}:{getattr(node, 'lineno', 0)}"

    def site(self, node: ast.AST) -> Site:
        return Site(self.info.path, getattr(node, "lineno", 0), self.info.node.name)

    def dynamic(self, node: ast.AST, detail: str = "dynamic or unsupported acquisition/control flow") -> None:
        self.analyzer.unsupported.append({"kind": "unsupported_syntax", "path": self.info.path,
                                          "line": getattr(node, "lineno", 0), "function": self.info.node.name,
                                          "detail": detail})


def _pairs(items: tuple[Held, ...]):
    for i, before in enumerate(items):
        for after in items[i + 1:]:
            if before.lock != after.lock:
                yield before, after


def _common(left: tuple[Held, ...], right: tuple[Held, ...]) -> tuple[Held, ...]:
    length = 0
    while length < min(len(left), len(right)) and left[length].lock == right[length].lock:
        length += 1
    return left[:length]


def _common_many(paths: list[tuple[Held, ...]]) -> tuple[Held, ...]:
    result = paths[0] if paths else ()
    for path in paths[1:]:
        result = _common(result, path)
    return result


def _bounded(paths: list[tuple[Held, ...]]) -> list[tuple[Held, ...]]:
    unique = list(dict.fromkeys(paths))
    return unique[:MAX_PATHS]


def _name(node: ast.AST) -> str | None:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        base = _name(node.value)
        return f"{base}.{node.attr}" if base else None
    return None


def _is_lock_constructor(node: ast.AST) -> bool:
    name = _name(node) or ""
    return name in {"Lock", "asyncio.Lock", "asyncio.locks.Lock"}


def _is_acquire(node: ast.AST) -> bool:
    return isinstance(node, ast.Attribute) and node.attr == "acquire"


def _tarjan(graph: dict[str, set[str]]) -> list[list[str]]:
    index = 0
    indices: dict[str, int] = {}
    low: dict[str, int] = {}
    stack: list[str] = []
    active: set[str] = set()
    components: list[list[str]] = []

    def visit(vertex: str) -> None:
        nonlocal index
        indices[vertex] = low[vertex] = index
        index += 1
        stack.append(vertex)
        active.add(vertex)
        for neighbor in sorted(graph[vertex]):
            if neighbor not in indices:
                visit(neighbor)
                low[vertex] = min(low[vertex], low[neighbor])
            elif neighbor in active:
                low[vertex] = min(low[vertex], indices[neighbor])
        if low[vertex] == indices[vertex]:
            component = []
            while True:
                member = stack.pop()
                active.remove(member)
                component.append(member)
                if member == vertex:
                    break
            components.append(sorted(component))

    for vertex in sorted(graph):
        if vertex not in indices:
            visit(vertex)
    return components


def analyze_paths(paths: list[str | Path], *, max_files: int = 500, max_bytes: int = 2_000_000,
                  max_depth: int = 8, aliases: dict[str, str] | None = None,
                  exclusions: tuple[str, ...] = ()) -> dict[str, Any]:
    return Analyzer(max_files=max_files, max_bytes=max_bytes, max_depth=max_depth,
                    aliases=aliases, exclusions=exclusions).run(paths)
