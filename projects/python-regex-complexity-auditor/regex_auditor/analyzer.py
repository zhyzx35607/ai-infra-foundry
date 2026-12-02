"""Python AST call-site discovery and source-level finding construction."""

from __future__ import annotations

import ast
import json
from collections.abc import Iterable
from dataclasses import asdict, dataclass
from enum import IntEnum
from pathlib import Path

from .pattern import analyze_pattern


class Severity(IntEnum):
    LOW = 1
    MEDIUM = 2
    HIGH = 3

    @classmethod
    def parse(cls, value: str) -> Severity:
        return cls[value.upper()]


@dataclass(frozen=True)
class Finding:
    path: str
    line: int
    column: int
    end_line: int
    end_column: int
    call: str
    pattern: str
    rule: str
    explanation: str
    severity: str
    confidence: str


_COMPILE_NAMES = {"compile", "re.compile"}
_API_NAMES = {"match", "fullmatch", "search", "findall", "finditer", "sub", "subn"}


def _name(node: ast.AST) -> str | None:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        parent = _name(node.value)
        return f"{parent}.{node.attr}" if parent else node.attr
    return None


def _constant_string(node: ast.AST) -> str | None:
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return node.value
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Add):
        left = _constant_string(node.left)
        right = _constant_string(node.right)
        if left is not None and right is not None and len(left) + len(right) <= 4096:
            return left + right
    return None


def _literal_regex(expr: ast.AST) -> str | None:
    value = _constant_string(expr)
    if value is not None:
        return value
    if isinstance(expr, ast.Call) and _name(expr.func) in _COMPILE_NAMES and expr.args:
        return _constant_string(expr.args[0])
    return None


class _Visitor(ast.NodeVisitor):
    def __init__(self, source: str, path: str, min_severity: Severity) -> None:
        self.source = source
        self.path = path
        self.min_severity = min_severity
        self.compiled: dict[str, str] = {}
        self.findings: list[Finding] = []

    def visit_Assign(self, node: ast.Assign) -> None:
        pattern = _literal_regex(node.value)
        if pattern is not None:
            for target in node.targets:
                if isinstance(target, ast.Name):
                    self.compiled[target.id] = pattern
        self.generic_visit(node)

    def visit_AnnAssign(self, node: ast.AnnAssign) -> None:
        pattern = _literal_regex(node.value) if node.value is not None else None
        if pattern is not None and isinstance(node.target, ast.Name):
            self.compiled[node.target.id] = pattern
        self.generic_visit(node)

    def visit_Call(self, node: ast.Call) -> None:
        call = _name(node.func) or "<call>"
        pattern: str | None = None
        if call in _COMPILE_NAMES and node.args:
            pattern = None
        elif call in {f"re.{name}" for name in _API_NAMES} and node.args:
            pattern_index = 0
            if len(node.args) > pattern_index:
                pattern = _constant_string(node.args[pattern_index])
        elif isinstance(node.func, ast.Attribute) and node.args:
            method = node.func.attr
            if method in _API_NAMES:
                pattern = self.compiled.get(_name(node.func.value) or "")
            elif method in {"sub", "subn"}:
                pattern = None
        if pattern is not None:
            self._record(node, call, pattern)
        self.generic_visit(node)

    def _record(self, node: ast.Call, call: str, pattern: str) -> None:
        for risk in analyze_pattern(pattern):
            severity = Severity.parse(risk.severity)
            if severity < self.min_severity:
                continue
            self.findings.append(Finding(
                path=self.path,
                line=node.lineno,
                column=node.col_offset + 1,
                end_line=getattr(node, "end_lineno", node.lineno),
                end_column=getattr(node, "end_col_offset", node.col_offset) + 1,
                call=call,
                pattern=pattern,
                rule=risk.rule,
                explanation=risk.message,
                severity=risk.severity,
                confidence=risk.confidence,
            ))


def analyze_source(source: str, path: str = "<string>", min_severity: Severity = Severity.LOW) -> list[Finding]:
    """Analyze one Python source string without evaluating dynamic expressions."""
    try:
        tree = ast.parse(source, filename=path)
    except SyntaxError:
        return []
    visitor = _Visitor(source, path, min_severity)
    visitor.visit(tree)
    return sorted(visitor.findings, key=lambda f: (f.path, f.line, f.column, f.rule, f.pattern))


def scan_path(path: str | Path, min_severity: Severity = Severity.LOW) -> list[Finding]:
    """Scan a Python file or recursively scan a directory."""
    root = Path(path)
    files = [root] if root.is_file() else sorted(root.rglob("*.py"))
    findings: list[Finding] = []
    for file_path in files:
        try:
            source = file_path.read_text(encoding="utf-8")
        except (OSError, UnicodeError):
            continue
        try:
            display_path = str(file_path.relative_to(root if root.is_dir() else root.parent))
        except ValueError:
            display_path = str(file_path)
        findings.extend(analyze_source(source, display_path, min_severity))
    return sorted(findings, key=lambda f: (f.path, f.line, f.column, f.rule, f.pattern))


def findings_json(findings: Iterable[Finding]) -> str:
    """Serialize findings with stable field order and compact formatting."""
    return json.dumps([asdict(finding) for finding in findings], sort_keys=True, indent=2)
