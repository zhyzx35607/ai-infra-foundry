from __future__ import annotations

import ast
from dataclasses import asdict, dataclass
from typing import Any


@dataclass(frozen=True)
class AnalysisLimits:
    max_nodes: int = 20_000
    max_aliases: int = 64


@dataclass(frozen=True)
class Diagnostic:
    code: str
    confidence: str
    line: int
    column: int
    end_line: int
    end_column: int
    message: str
    dataflow: str

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)


@dataclass
class Stream:
    origin: str
    description: str
    kind: str
    materialized: bool = False
    traversals: int = 0
    consumed: bool = False
    partial: bool = False


MATERIALIZERS = {"list", "tuple", "set", "sorted", "dict"}
FULL_CONSUMERS = {"sum", "min", "max", "any", "all", "join"}
ITERATOR_CALLS = {"iter", "enumerate", "zip", "map", "filter", "reversed"}
PARTIAL_CALLS = {"next", "islice"}


def _name(node: ast.AST) -> str | None:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        return node.attr
    return None


class Analyzer(ast.NodeVisitor):
    """A deliberately bounded, flow-insensitive-within-block stream tracker."""

    def __init__(self, limits: AnalysisLimits | None = None):
        self.limits = limits or AnalysisLimits()
        self.diagnostics: list[Diagnostic] = []
        self.streams: dict[str, Stream] = {}
        self.aliases: dict[str, str] = {}
        self.generators: set[str] = set()
        self.nodes_seen = 0
        self.truncated = False

    def analyze(self, source: str, filename: str = "<string>") -> list[dict[str, Any]]:
        tree = ast.parse(source, filename=filename)
        self.visit(tree)
        for alias, origin in self.aliases.items():
            stream = self.streams.get(origin)
            if stream and not stream.consumed and not stream.materialized:
                self._emit("uncertain-consumption", "medium", self._node_for_alias(alias),
                           f"Iterator '{alias}' may leave its stream unconsumed",
                           f"{stream.description} -> {alias}; no recognized terminal consumer")
        if self.truncated:
            self.diagnostics.append(Diagnostic("analysis-limit", "low", 1, 0, 1, 0,
                "Analysis stopped at the configured AST node limit", "Further dataflow was not inspected"))
        return [d.to_dict() for d in sorted(self.diagnostics, key=lambda d: (d.line, d.column, d.code, d.message))]

    def _node_for_alias(self, alias: str) -> ast.AST:
        return getattr(self, "last_assignments", {}).get(alias, ast.Module())

    def visit(self, node: ast.AST) -> Any:
        self.nodes_seen += 1
        if self.nodes_seen > self.limits.max_nodes:
            self.truncated = True
            return None
        return super().visit(node)

    def visit_FunctionDef(self, node: ast.FunctionDef) -> None:
        if any(isinstance(n, (ast.Yield, ast.YieldFrom)) for n in ast.walk(node)):
            self.generators.add(node.name)
        for statement in node.body:
            self.visit(statement)

    visit_AsyncFunctionDef = visit_FunctionDef

    def visit_Assign(self, node: ast.Assign) -> None:
        stream = self._stream_from(node.value)
        if stream:
            for target in node.targets:
                if isinstance(target, ast.Name):
                    if len(self.aliases) >= self.limits.max_aliases:
                        self.truncated = True
                        continue
                    self.aliases[target.id] = stream.origin
                    self.streams[stream.origin] = stream
                    if not hasattr(self, "last_assignments"):
                        self.last_assignments = {}
                    self.last_assignments[target.id] = target
        self.generic_visit(node)

    def visit_AnnAssign(self, node: ast.AnnAssign) -> None:
        if node.value:
            self.visit_Assign(ast.Assign(targets=[node.target], value=node.value))

    def visit_For(self, node: ast.For) -> None:
        origin = self._origin(node.iter)
        if origin:
            stream = self.streams.get(origin)
            if stream:
                stream.traversals += 1
                stream.consumed = True
                stream.partial = True
                if stream.traversals > 1:
                    self._emit("repeated-traversal", "high", node.iter,
                               "The same iterator is traversed by another loop",
                               f"{stream.description} -> {origin} -> loop at line {node.lineno}")
        self.visit(node.iter)
        self.visit(node.target)
        for statement in node.body + node.orelse:
            self.visit(statement)

    def visit_Call(self, node: ast.Call) -> None:
        name = _name(node.func)
        if name in MATERIALIZERS and node.args:
            origin = self._origin(node.args[0])
            if origin:
                stream = self.streams.get(origin)
                if stream:
                    stream.consumed = True
                    stream.materialized = True
                    self._emit("eager-materialization", "high", node,
                               f"'{name}()' eagerly materializes an iterator",
                               f"{stream.description} -> {origin} -> {name}() allocates a collection")
        elif name in FULL_CONSUMERS and node.args:
            origin = self._origin(node.args[0])
            if origin and origin in self.streams:
                self.streams[origin].consumed = True
        elif name in PARTIAL_CALLS and node.args:
            origin = self._origin(node.args[0])
            if origin and origin in self.streams:
                self.streams[origin].partial = True
                self.streams[origin].consumed = True
                self._emit("uncertain-consumption", "medium", node,
                           f"'{name}()' consumes only part of an iterator",
                           f"{self.streams[origin].description} -> {origin} -> {name}(); remainder may be unused")
        elif name in ITERATOR_CALLS:
            for arg in node.args:
                origin = self._origin(arg)
                if origin and origin in self.streams:
                    self.streams[origin].description += f" -> {name}()"
        self.generic_visit(node)

    def _stream_from(self, expression: ast.AST) -> Stream | None:
        if isinstance(expression, ast.Name) and expression.id in self.aliases:
            return self.streams[self.aliases[expression.id]]
        if isinstance(expression, (ast.GeneratorExp,)):
            origin = f"generator@{expression.lineno}:{expression.col_offset}"
            return Stream(origin, "generator expression", "generator")
        if isinstance(expression, ast.Call):
            name = _name(expression.func)
            if name in self.generators:
                origin = f"{name}()@{expression.lineno}:{expression.col_offset}"
                return Stream(origin, f"generator function {name}()", "generator")
            if name in ITERATOR_CALLS or name in {"range", "open"}:
                origin = f"{name}@{expression.lineno}:{expression.col_offset}"
                return Stream(origin, f"iterator-producing {name}()", "iterator")
        return None

    def _origin(self, expression: ast.AST) -> str | None:
        if isinstance(expression, ast.Name):
            return self.aliases.get(expression.id)
        if isinstance(expression, ast.Call):
            stream = self._stream_from(expression)
            if stream:
                self.streams.setdefault(stream.origin, stream)
                return stream.origin
        return None

    def _emit(self, code: str, confidence: str, node: ast.AST, message: str, dataflow: str) -> None:
        self.diagnostics.append(Diagnostic(code, confidence,
            getattr(node, "lineno", 1), getattr(node, "col_offset", 0),
            getattr(node, "end_lineno", getattr(node, "lineno", 1)),
            getattr(node, "end_col_offset", getattr(node, "col_offset", 0)), message, dataflow))


def analyze(source: str, filename: str = "<string>", limits: AnalysisLimits | None = None) -> list[dict[str, Any]]:
    return Analyzer(limits).analyze(source, filename)
