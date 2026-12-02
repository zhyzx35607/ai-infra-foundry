"""AST extraction and bounded wait-for cycle analysis."""

from __future__ import annotations

import ast
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True, order=True)
class Location:
    file: str
    line: int
    column: int

    def json(self) -> dict[str, object]:
        return {"file": self.file, "line": self.line, "column": self.column}


@dataclass(frozen=True)
class AnalysisLimits:
    max_tasks: int = 128
    max_edges: int = 512
    max_cycle_length: int = 16


@dataclass(frozen=True)
class Edge:
    source: str
    target: str
    kind: str
    location: Location
    conditional: bool = False


class Extractor(ast.NodeVisitor):
    def __init__(self, file: str, limits: AnalysisLimits):
        self.file = file
        self.limits = limits
        self.edges: list[Edge] = []
        self.diagnostics: list[dict[str, object]] = []
        self.tasks: dict[str, str] = {}
        self.task_locks: dict[str, set[str]] = {}
        self.task_awaits: dict[str, set[str]] = {}
        self.current_task = "main"
        self.conditional = False

    def location(self, node: ast.AST) -> Location:
        return Location(self.file, getattr(node, "lineno", 1), getattr(node, "col_offset", 0) + 1)

    def diagnostic(self, node: ast.AST, code: str, message: str) -> None:
        self.diagnostics.append({"code": code, "message": message, "location": self.location(node).json()})

    def edge(self, source: str, target: str, kind: str, node: ast.AST) -> None:
        if len(self.edges) >= self.limits.max_edges:
            self.diagnostic(node, "edge_limit", f"analysis stopped at max_edges={self.limits.max_edges}")
            return
        self.edges.append(Edge(source, target, kind, self.location(node), self.conditional))

    @staticmethod
    def dotted(node: ast.AST) -> str:
        if isinstance(node, ast.Name):
            return node.id
        if isinstance(node, ast.Attribute):
            prefix = Extractor.dotted(node.value)
            return f"{prefix}.{node.attr}" if prefix else node.attr
        return ""

    def visit_AsyncFunctionDef(self, node: ast.AsyncFunctionDef) -> None:
        task = node.name
        if task not in self.tasks and len(self.tasks) >= self.limits.max_tasks:
            self.diagnostic(node, "task_limit", f"analysis stopped at max_tasks={self.limits.max_tasks}")
            return
        previous = self.current_task
        self.current_task = task
        self.tasks.setdefault(task, task)
        for stmt in node.body:
            self.visit(stmt)
        self.current_task = previous

    def visit_If(self, node: ast.If) -> None:
        old = self.conditional
        self.conditional = True
        for stmt in node.body + node.orelse:
            self.visit(stmt)
        self.conditional = old

    def visit_While(self, node: ast.While) -> None:
        old = self.conditional
        self.conditional = True
        for stmt in node.body + node.orelse:
            self.visit(stmt)
        self.conditional = old

    def visit_For(self, node: ast.For) -> None:
        old = self.conditional
        self.conditional = True
        for stmt in node.body + node.orelse:
            self.visit(stmt)
        self.conditional = old

    def visit_With(self, node: ast.With) -> None:
        for item in node.items:
            name = self.dotted(item.context_expr)
            if name.endswith(".acquire"):
                name = name.rsplit(".", 1)[0]
            if name and not name.startswith("asyncio."):
                self.task_locks.setdefault(self.current_task, set()).add(name)
                self.edge(self.current_task, name, "lock_wait", item.context_expr)
            else:
                self.diagnostic(item.context_expr, "unsupported_lock", "lock expression is not a simple name")
        for stmt in node.body:
            self.visit(stmt)

    def visit_AsyncWith(self, node: ast.AsyncWith) -> None:
        self.visit_With(ast.With(items=node.items, body=node.body, type_comment=None))

    def visit_Await(self, node: ast.Await) -> None:
        value = node.value
        if isinstance(value, ast.Call):
            dotted = self.dotted(value.func)
            if dotted.endswith(".acquire"):
                lock = dotted.rsplit(".", 1)[0]
                self.task_locks.setdefault(self.current_task, set()).add(lock)
                self.edge(self.current_task, lock, "lock_wait", node)
            elif dotted.endswith(".wait"):
                self.diagnostic(node, "unsupported_wait", "event/condition waits are outside the supported model")
            else:
                self.diagnostic(node, "unsupported_await", f"unsupported awaited call {dotted or '<expression>'}")
        elif isinstance(value, ast.Name) and value.id in self.tasks:
            target = self.tasks[value.id]
            self.task_awaits.setdefault(self.current_task, set()).add(target)
            self.edge(self.current_task, target, "task_join", node)
        elif isinstance(value, ast.Name) and value.id.endswith("_task"):
            self.task_awaits.setdefault(self.current_task, set()).add(value.id)
            self.edge(self.current_task, value.id, "task_join", node)
        else:
            self.diagnostic(node, "unsupported_await", "await target is not a recognized task or lock acquisition")
        self.generic_visit(node.value)

    def visit_Assign(self, node: ast.Assign) -> None:
        value = node.value
        if isinstance(value, ast.Call) and self.dotted(value.func) in {"asyncio.create_task", "create_task"}:
            if len(self.tasks) >= self.limits.max_tasks:
                self.diagnostic(node, "task_limit", f"analysis stopped at max_tasks={self.limits.max_tasks}")
            elif value.args and isinstance(value.args[0], ast.Call):
                coro = value.args[0]
                target = self.dotted(coro.func)
                for lhs in node.targets:
                    if isinstance(lhs, ast.Name):
                        self.tasks[lhs.id] = target
                self.visit(coro)
            else:
                self.diagnostic(node, "unsupported_task", "create_task argument must be a direct coroutine call")
        else:
            self.generic_visit(node)

    def visit_Call(self, node: ast.Call) -> None:
        if self.dotted(node.func) in {"asyncio.gather", "gather"}:
            self.diagnostic(node, "unsupported_join", "gather is not modeled as an individual task join")
        elif self.dotted(node.func).endswith(".release"):
            # A release can make a lock wait feasible only along an interleaving, so it is recorded as context.
            pass
        elif self.dotted(node.func) in {"asyncio.create_task", "create_task"}:
            self.diagnostic(node, "unsupported_task", "task creation must be assigned to a simple name")
        self.generic_visit(node)


def analyze_source(source: str, file: str = "<string>", limits: AnalysisLimits | None = None) -> dict[str, object]:
    limits = limits or AnalysisLimits()
    extractor = Extractor(file, limits)
    try:
        tree = ast.parse(source, filename=file)
    except SyntaxError as exc:
        return {"file": file, "findings": [], "diagnostics": [{"code": "syntax_error", "message": exc.msg,
                "location": {"file": file, "line": exc.lineno or 1, "column": exc.offset or 1}}], "graph": {"nodes": [], "edges": []}}
    extractor.visit(tree)
    edges = extractor.edges
    adjacency: dict[str, list[Edge]] = {}
    for edge in edges:
        adjacency.setdefault(edge.source, []).append(edge)
    lock_owners: dict[str, list[str]] = {}
    for edge in edges:
        if edge.kind == "lock_wait":
            lock_owners.setdefault(edge.target, []).append(edge.source)
    # A task waiting on a lock may depend on another task that also uses it.
    # Preserve the acquisition source location on this inferred contention edge.
    for edge in edges:
        if edge.kind == "lock_wait":
            for owner in lock_owners.get(edge.target, []):
                if owner != edge.source:
                    adjacency.setdefault(edge.target, []).append(Edge(edge.target, owner, "lock_owned_by", edge.location, edge.conditional))
    findings: dict[tuple[str, ...], dict[str, object]] = {}
    def walk(start: str, node: str, path: list[Edge], seen: set[str]) -> None:
        if len(path) >= limits.max_cycle_length:
            return
        for edge in adjacency.get(node, []):
            if edge.target == start:
                cycle = path + [edge]
                names = [item.source for item in cycle]
                canonical = tuple(sorted(names))
                conditional = any(item.conditional for item in cycle)
                certainty = "requires_runtime_assumptions" if conditional else "definite_structural"
                witness = [{"from": item.source, "to": item.target, "kind": item.kind,
                            "location": item.location.json()} for item in cycle]
                findings[canonical] = {"kind": "wait_for_cycle", "confidence": certainty,
                                       "witness": witness}
            elif edge.target not in seen and edge.target in adjacency:
                walk(start, edge.target, path + [edge], seen | {edge.target})
    for start in sorted(adjacency):
        walk(start, start, [], {start})
    nodes = sorted({edge.source for edge in edges} | {edge.target for edge in edges})
    return {"file": file, "findings": [findings[key] for key in sorted(findings)],
            "diagnostics": sorted(extractor.diagnostics, key=lambda item: (item["location"]["line"], item["code"])),
            "graph": {"nodes": nodes, "edges": [{"from": edge.source, "to": edge.target,
                "kind": edge.kind, "location": edge.location.json(), "conditional": edge.conditional}
                for edge in sorted(edges, key=lambda item: (item.location.line, item.source, item.target))]}}


def analyze_file(path: Path, limits: AnalysisLimits | None = None) -> dict[str, object]:
    return analyze_source(path.read_text(encoding="utf-8"), str(path), limits)
