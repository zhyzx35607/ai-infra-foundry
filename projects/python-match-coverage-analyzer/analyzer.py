"""Conservative static coverage analysis for Python structural pattern matching."""
from __future__ import annotations

import argparse
import ast
import json
import sys
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any


@dataclass(frozen=True)
class Finding:
    file: str
    line: int
    column: int
    kind: str
    message: str
    confidence: str


def literal(node: ast.AST) -> tuple[bool, Any]:
    if isinstance(node, ast.Constant):
        return True, node.value
    if isinstance(node, ast.UnaryOp) and isinstance(node.op, (ast.USub, ast.UAdd)) and isinstance(node.operand, ast.Constant) and isinstance(node.operand.value, (int, float, complex)):
        return True, -node.operand.value if isinstance(node.op, ast.USub) else node.operand.value
    return False, None


def pattern_values(pattern: ast.pattern) -> set[tuple[type, Any]] | None:
    """Return exact finite values represented, or None when not provable."""
    if isinstance(pattern, ast.MatchValue):
        ok, value = literal(pattern.value)
        if ok and isinstance(value, (str, bytes, int, float, bool, type(None))):
            return {(type(value), value)}
        if isinstance(pattern.value, ast.Attribute) and isinstance(pattern.value.value, ast.Name):
            return {(pattern.value.value.id, pattern.value.attr)}
    if isinstance(pattern, ast.MatchSingleton):
        return {(type(pattern.value), pattern.value)}
    if isinstance(pattern, ast.MatchOr):
        result: set[tuple[type, Any]] = set()
        for item in pattern.patterns:
            values = pattern_values(item)
            if values is None:
                return None
            result.update(values)
        return result
    if isinstance(pattern, ast.MatchAs) and pattern.pattern is None and pattern.name is None:
        return None  # wildcard is handled separately
    return None


def is_wildcard(pattern: ast.pattern) -> bool:
    return isinstance(pattern, ast.MatchAs) and pattern.pattern is None and pattern.name is None


def enum_domain(subject: ast.expr, tree: ast.Module) -> set[tuple[Any, ...]] | None:
    """Recognize simple local Enum declarations and subjects named by their class."""
    if not isinstance(subject, ast.Name):
        return None
    enums: dict[str, set[tuple[Any, ...]]] = {}
    for node in tree.body:
        if not isinstance(node, ast.ClassDef) or not any(isinstance(base, ast.Name) and base.id in {"Enum", "IntEnum", "StrEnum"} for base in node.bases):
            continue
        members = set()
        for stmt in node.body:
            if isinstance(stmt, ast.Assign) and len(stmt.targets) == 1 and isinstance(stmt.targets[0], ast.Name):
                ok, value = literal(stmt.value)
                if ok and isinstance(value, (str, int, bool)):
                    members.add((node.name, stmt.targets[0].id))
        if members:
            enums[node.name] = members
    # `match x` is associated only when a nearby annotation identifies its enum.
    for node in ast.walk(tree):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            for arg in (*node.args.posonlyargs, *node.args.args, *node.args.kwonlyargs):
                if arg.arg == subject.id and isinstance(arg.annotation, ast.Name):
                    return enums.get(arg.annotation.id)
    return None


class Analyzer(ast.NodeVisitor):
    def __init__(self, filename: str, tree: ast.Module, budget: int):
        self.filename, self.tree, self.budget = filename, tree, budget
        self.findings: list[Finding] = []
        self._matches = 0

    def add(self, node: ast.AST, kind: str, message: str, confidence: str = "certain") -> None:
        self.findings.append(Finding(self.filename, node.lineno, node.col_offset + 1, kind, message, confidence))

    def visit_Match(self, node: ast.Match) -> None:
        self._matches += 1
        if self._matches > self.budget:
            self.add(node, "budget", "match analysis budget exceeded; remaining matches were not analyzed", "unknown")
            return
        domain = enum_domain(node.subject, self.tree)
        has_top_level_wildcard = any(is_wildcard(case.pattern) and case.guard is None for case in node.cases)
        covered: set[tuple[Any, ...]] = set()
        wildcard_seen = False
        for case in node.cases:
            pat = case.pattern
            guarded = case.guard is not None
            values = pattern_values(pat)
            if domain is not None and isinstance(pat, ast.MatchValue) and isinstance(pat.value, ast.Attribute) and isinstance(pat.value.value, ast.Name):
                values = {(pat.value.value.id, pat.value.attr)}
            wildcard = is_wildcard(pat)
            if wildcard_seen and not guarded:
                self.add(pat, "unreachable", "case is unreachable after an unguarded wildcard", "certain")
            elif not guarded and values is not None and values and values <= covered:
                self.add(pat, "unreachable", "literal pattern is fully covered by earlier unguarded cases", "certain")
            if not guarded and values is not None:
                covered.update(values)
            if wildcard and not guarded:
                wildcard_seen = True
            self.generic_visit(case)
        if domain is not None and not wildcard_seen:
            missing = domain - covered
            if missing:
                names = ", ".join(f"{enum}.{member}" for enum, member in sorted(missing))
                self.add(node, "uncovered", f"enum-like domain has uncovered values: {names}", "probable")
            else:
                self.add(node, "exhaustive", "all recognized enum-like values are covered", "probable")
        elif domain is None and not has_top_level_wildcard:
            self.add(node, "unknown-domain", "subject domain is open or dynamic; exhaustiveness is unknown", "unknown")


def analyze_source(source: str, filename: str = "<string>", budget: int = 10000) -> list[Finding]:
    try:
        tree = ast.parse(source, filename=filename)
    except SyntaxError as exc:
        return [Finding(filename, exc.lineno or 1, exc.offset or 1, "syntax-error", exc.msg, "certain")]
    analyzer = Analyzer(filename, tree, max(0, budget))
    analyzer.visit(tree)
    return sorted(analyzer.findings, key=lambda f: (f.line, f.column, f.kind, f.message))


def render_text(findings: list[Finding]) -> str:
    return "\n".join(f"{f.file}:{f.line}:{f.column}: {f.kind} ({f.confidence}): {f.message}" for f in findings)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", nargs="+", type=Path)
    parser.add_argument("--format", choices=("text", "json"), default="text")
    parser.add_argument("--budget", type=int, default=10000, help="maximum match statements analyzed per file")
    args = parser.parse_args(argv)
    findings = []
    for path in sorted(args.files, key=lambda p: str(p)):
        findings.extend(analyze_source(path.read_text(encoding="utf-8"), str(path), args.budget))
    if args.format == "json":
        print(json.dumps([asdict(item) for item in findings], sort_keys=True, separators=(",", ":")))
    else:
        print(render_text(findings))
    return 1 if any(f.kind == "syntax-error" for f in findings) else 0


if __name__ == "__main__":
    sys.exit(main())
