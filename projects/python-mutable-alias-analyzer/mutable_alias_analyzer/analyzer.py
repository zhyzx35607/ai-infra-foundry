"""AST-based mutable alias analysis with bounded function summaries."""

from __future__ import annotations

import ast
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

MUTATORS = {"append", "extend", "insert", "remove", "pop", "clear", "sort", "reverse",
            "update", "setdefault", "add", "discard", "write", "writelines"}
READ_ONLY_BUILTINS = {"len", "repr", "str", "bool", "int", "float", "tuple", "frozenset",
                      "sorted", "min", "max", "sum", "any", "all", "iter", "next", "type"}


@dataclass(frozen=True)
class Origin:
    name: str
    line: int
    column: int


@dataclass
class FunctionSummary:
    parameters: tuple[str, ...]
    returns: set[str] = field(default_factory=set)
    calls: list[tuple[ast.Call, dict[str, set[str]]]] = field(default_factory=list)


class FunctionAnalyzer(ast.NodeVisitor):
    def __init__(self, function: ast.FunctionDef | ast.AsyncFunctionDef,
                 summaries: dict[str, FunctionSummary], path: str, suppressions: set[str]):
        self.function = function
        self.summaries = summaries
        self.path = path
        self.suppressions = suppressions
        self.env: dict[str, set[str]] = {}
        self.containers: dict[str, set[str]] = {}
        self.findings: list[dict[str, Any]] = []
        self.summary = FunctionSummary(tuple(arg.arg for arg in function.args.args))
        self.scope = function.name
        for parameter in self.summary.parameters:
            self.env[parameter] = {f"param:{parameter}"}

    def _location(self, node: ast.AST) -> dict[str, Any]:
        return {"path": self.path, "line": getattr(node, "lineno", 1),
                "column": getattr(node, "col_offset", 0) + 1,
                "end_line": getattr(node, "end_lineno", getattr(node, "lineno", 1)),
                "end_column": getattr(node, "end_col_offset", 0) + 1}

    def _value(self, node: ast.AST | None) -> set[str]:
        if node is None:
            return set()
        if isinstance(node, ast.Name):
            return set(self.env.get(node.id, ()))
        if isinstance(node, (ast.List, ast.Dict, ast.Set)):
            key = f"object:{self.path}:{node.lineno}:{node.col_offset}"
            return {key}
        if isinstance(node, ast.Tuple):
            return set().union(*(self._value(item) for item in node.elts)) if node.elts else set()
        if isinstance(node, ast.Subscript):
            key = ast.unparse(node.value)
            return set(self.containers.get(key, self.containers.get("object:" + key, ())))
        if isinstance(node, ast.Call):
            return self._call_value(node)
        if isinstance(node, ast.IfExp):
            return self._value(node.body) | self._value(node.orelse)
        if isinstance(node, ast.NamedExpr):
            value = self._value(node.value)
            self._assign(node.target, value, node)
            return value
        return set()

    def _assign(self, target: ast.AST, value: set[str], node: ast.AST) -> None:
        if isinstance(target, ast.Name):
            self.env[target.id] = set(value)
            aliases = {item for item in value if not item.startswith(f"object:{self.path}:")}
            if aliases:
                self._finding("alias", target.id, node, aliases, "high")
        elif isinstance(target, (ast.Tuple, ast.List)):
            expanded = set().union(*(self.containers.get(origin, set()) for origin in value))
            values = sorted(expanded) if expanded else list(value)
            for index, child in enumerate(target.elts):
                self._assign(child, {values[index]} if index < len(values) else set(value), node)
        elif isinstance(target, ast.Subscript):
            key = ast.unparse(target.value)
            self.containers.setdefault(key, set()).update(value)

    def _finding(self, kind: str, target: str, node: ast.AST, origins: set[str], confidence: str) -> None:
        if self.suppressions and (kind in self.suppressions or "all" in self.suppressions):
            return
        origin_names = sorted(origins)
        creation = self._location(node)
        self.findings.append({"kind": kind, "function": self.scope, "target": target,
                              "confidence": confidence, "alias_path": origin_names + [target],
                              "origin": origin_names[0] if origin_names else "unknown",
                              "alias_site": creation, "mutation_site": self._location(node)})

    def _call_value(self, node: ast.Call) -> set[str]:
        name = node.func.id if isinstance(node.func, ast.Name) else ""
        summary = self.summaries.get(name)
        if summary:
            binding = {parameter: self._value(argument)
                       for parameter, argument in zip(summary.parameters, node.args)}
            self.summary.calls.append((node, binding))
            result: set[str] = set()
            for returned in summary.returns:
                result.update(binding.get(returned, {f"unknown:{name}"}))
            return result
        if isinstance(node.func, ast.Attribute) and node.func.attr in MUTATORS:
            return set(self.containers.get(ast.unparse(node.func.value), ()))
        if name in {"list", "dict", "set", "bytearray"}:
            return {f"object:{self.path}:{node.lineno}:{node.col_offset}"}
        return set()

    def visit_Assign(self, node: ast.Assign) -> None:
        value = self._value(node.value)
        if isinstance(node.value, (ast.List, ast.Dict, ast.Set)):
            object_id = next(iter(value))
            elements = set().union(*(self._value(item) for item in getattr(node.value, "elts", [])))
            if isinstance(node.value, ast.Dict):
                elements |= set().union(*(self._value(item) for item in node.value.values))
            self.containers[object_id] = elements
            for target in node.targets:
                if isinstance(target, ast.Name):
                    self.containers[target.id] = elements
                    self.containers["object:" + target.id] = elements
        for target in node.targets:
            self._assign(target, value, node)
        self.generic_visit(node.value)

    def visit_AnnAssign(self, node: ast.AnnAssign) -> None:
        value = self._value(node.value)
        self._assign(node.target, value, node)
        if node.value:
            self.visit(node.value)

    def visit_AugAssign(self, node: ast.AugAssign) -> None:
        self.visit(node.value)

    def visit_For(self, node: ast.For | ast.AsyncFor) -> None:
        self.env[ast.unparse(node.target)] = self._value(node.iter)
        self.visit(node.iter)
        for statement in node.body + node.orelse:
            self.visit(statement)

    def visit_Return(self, node: ast.Return) -> None:
        if isinstance(node.value, ast.Name) and node.value.id in self.summary.parameters:
            self.summary.returns.add(node.value.id)
        self.generic_visit(node)

    def visit_FunctionDef(self, node: ast.FunctionDef) -> None:
        if node is self.function:
            for statement in node.body:
                self.visit(statement)
            return
        closure_values = set().union(*(self.env.get(name, set()) for name in _loaded_names(node)))
        if closure_values:
            self._finding("closure_escape", node.name, node, closure_values, "medium")

    visit_AsyncFunctionDef = visit_FunctionDef

    def visit_Call(self, node: ast.Call) -> None:
        if isinstance(node.func, ast.Attribute) and node.func.attr in MUTATORS:
            target = ast.unparse(node.func.value)
            origins = self.env.get(target, self.containers.get(target, set()))
            if not origins and isinstance(node.func.value, ast.Subscript):
                origins = self.containers.get(ast.unparse(node.func.value.value), set())
            external_origins = {origin for origin in origins
                                if not origin.startswith(f"object:{self.path}:")}
            if external_origins:
                confidence = "high" if not any(origin.startswith("unknown:") for origin in origins) else "low"
                self._finding("mutation", target, node, external_origins, confidence)
        elif not (isinstance(node.func, ast.Name) and
                  (node.func.id in self.summaries or node.func.id in READ_ONLY_BUILTINS)):
            arguments = set().union(*(self._value(arg) for arg in node.args)) if node.args else set()
            if arguments:
                self._finding("unknown_call_escape", ast.unparse(node.func), node, arguments, "low")
        self.generic_visit(node)

    def visit_Lambda(self, node: ast.Lambda) -> None:
        values = set().union(*(self.env.get(name, set()) for name in _loaded_names(node)))
        if values:
            self._finding("closure_escape", "lambda", node, values, "medium")


def _loaded_names(node: ast.AST) -> set[str]:
    return {child.id for child in ast.walk(node) if isinstance(child, ast.Name)
            and isinstance(child.ctx, ast.Load)}


def _suppression_lines(source: str) -> dict[int, set[str]]:
    result: dict[int, set[str]] = {}
    for number, line in enumerate(source.splitlines(), 1):
        marker = "alias-analyzer: ignore"
        if marker in line:
            suffix = line.split(marker, 1)[1].strip()
            result[number] = {item.strip() for item in suffix.split(",") if item.strip()} or {"all"}
    return result


def analyze_source(source: str, path: str = "<string>", *, max_call_depth: int = 3) -> dict[str, Any]:
    """Analyze one source unit and return deterministic findings."""
    if max_call_depth < 1:
        raise ValueError("max_call_depth must be positive")
    tree = ast.parse(source, filename=path)
    functions = [node for node in ast.walk(tree) if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef))]
    summaries = {function.name: FunctionSummary(tuple(arg.arg for arg in function.args.args))
                 for function in functions}
    # Discover parameter returns before evaluating callers. The bounded pass propagates summaries.
    for _ in range(max_call_depth):
        for function in functions:
            for node in ast.walk(function):
                if (isinstance(node, ast.Return) and isinstance(node.value, ast.Name)
                        and node.value.id in summaries[function.name].parameters):
                    summaries[function.name].returns.add(node.value.id)
    suppressions = _suppression_lines(source)
    findings: list[dict[str, Any]] = []
    for function in functions:
        analyzer = FunctionAnalyzer(function, summaries, path, set())
        analyzer.visit(function)
        for finding in analyzer.findings:
            line = finding["mutation_site"]["line"]
            ignored = suppressions.get(line, set()) | suppressions.get(finding["alias_site"]["line"], set())
            if "all" not in ignored and finding["kind"] not in ignored:
                findings.append(finding)
    findings.sort(key=lambda item: (item["mutation_site"]["path"], item["mutation_site"]["line"],
                                    item["mutation_site"]["column"], item["kind"], item["target"]))
    return {"findings": findings, "summary": {"finding_count": len(findings),
            "high": sum(item["confidence"] == "high" for item in findings),
            "medium": sum(item["confidence"] == "medium" for item in findings),
            "low": sum(item["confidence"] == "low" for item in findings)}}


def analyze_paths(paths: list[str | Path], *, exclusions: tuple[str, ...] = (),
                  max_files: int = 500, max_bytes: int = 2_000_000,
                  max_call_depth: int = 3) -> dict[str, Any]:
    """Analyze Python files in paths with resource bounds."""
    files: set[Path] = set()
    for item in paths:
        path = Path(item)
        if path.is_dir():
            files.update(candidate for candidate in path.rglob("*.py") if candidate.is_file())
        elif path.is_file() and path.suffix == ".py":
            files.add(path)
        else:
            raise ValueError(f"not a Python file or directory: {path}")
    findings: list[dict[str, Any]] = []
    for path in sorted(files):
        normalized = str(path)
        if any(exclusion in normalized for exclusion in exclusions):
            continue
        if len(findings) >= max_files:
            raise ValueError(f"file limit exceeded ({max_files})")
        content = path.read_bytes()
        if len(content) > max_bytes:
            raise ValueError(f"file exceeds byte limit ({max_bytes}): {path}")
        findings.extend(analyze_source(content.decode("utf-8"), normalized,
                                       max_call_depth=max_call_depth)["findings"])
    findings.sort(key=lambda item: (item["mutation_site"]["path"], item["mutation_site"]["line"],
                                    item["mutation_site"]["column"], item["kind"], item["target"]))
    return {"findings": findings, "summary": {"finding_count": len(findings),
            "high": sum(item["confidence"] == "high" for item in findings),
            "medium": sum(item["confidence"] == "medium" for item in findings),
            "low": sum(item["confidence"] == "low" for item in findings)}}
