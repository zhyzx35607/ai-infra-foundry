"""AST-only serialization and taint analyzer."""
from __future__ import annotations

import ast
import fnmatch
from pathlib import Path
from typing import Any

SINKS = {"pickle.load", "pickle.loads", "dill.load", "dill.loads", "joblib.load", "yaml.load", "yaml.unsafe_load", "yaml.safe_load"}
SOURCES = {"input", "request.args.get", "request.form.get", "request.json"}
SAFE_YAML = {"yaml.safe_load"}
VALIDATORS = {"int", "float", "str", "bool"}
SERIALIZERS = {"pickle.dump", "pickle.dumps", "dill.dump", "dill.dumps", "joblib.dump", "yaml.dump", "yaml.safe_dump", "json.dump", "json.dumps", "json.load", "json.loads", *SINKS, "yaml.safe_load"}


def dotted(node: ast.AST) -> str:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        left = dotted(node.value)
        return f"{left}.{node.attr}" if left else node.attr
    return ""


class Analyzer(ast.NodeVisitor):
    def __init__(self, source: str, filename: str, allowlist: list[str] | None = None):
        self.source, self.filename = source, filename
        self.lines = source.splitlines()
        self.env: dict[str, tuple[str, int, str] | None] = {}
        self.findings: list[dict[str, Any]] = []
        self.boundaries: list[dict[str, Any]] = []
        self.allowlist = allowlist or []
        self.functions: list[str] = []

    def expr_taint(self, node: ast.AST) -> tuple[str, int, str] | None:
        if isinstance(node, ast.Name):
            return self.env.get(node.id)
        if isinstance(node, ast.Call):
            name = dotted(node.func)
            if not name and isinstance(node.func, ast.Name):
                name = node.func.id
            short_name = name.split(".")[-1]
            if name in SOURCES or name.endswith((".args.get", ".form.get", ".json")) or short_name in {"input", "read", "readline"}:
                return (name, node.lineno, "untrusted source")
            if name in VALIDATORS:
                return None
            if name in SAFE_YAML:
                return None
            for arg in node.args:
                taint = self.expr_taint(arg)
                if taint:
                    return taint
        if isinstance(node, (ast.BinOp, ast.JoinedStr, ast.List, ast.Tuple, ast.Dict, ast.Subscript)):
            for child in ast.iter_child_nodes(node):
                taint = self.expr_taint(child)
                if taint:
                    return taint
        if isinstance(node, ast.UnaryOp):
            return self.expr_taint(node.operand)
        if isinstance(node, ast.IfExp):
            return self.expr_taint(node.body) or self.expr_taint(node.orelse)
        return None

    def visit_FunctionDef(self, node: ast.FunctionDef) -> None:
        self.functions.append(node.name)
        for stmt in node.body:
            self.visit(stmt)
        self.functions.pop()

    visit_AsyncFunctionDef = visit_FunctionDef

    def visit_Assign(self, node: ast.Assign) -> None:
        value = self.expr_taint(node.value)
        for target in node.targets:
            if isinstance(target, ast.Name):
                self.env[target.id] = value
        self.visit(node.value)

    def visit_AugAssign(self, node: ast.AugAssign) -> None:
        value = self.expr_taint(node.value) or self.expr_taint(node.target)
        if isinstance(node.target, ast.Name):
            self.env[node.target.id] = value
        self.visit(node.value)

    def visit_NamedExpr(self, node: ast.NamedExpr) -> None:
        value = self.expr_taint(node.value)
        if isinstance(node.target, ast.Name):
            self.env[node.target.id] = value
        self.visit(node.value)

    def visit_AnnAssign(self, node: ast.AnnAssign) -> None:
        if isinstance(node.target, ast.Name):
            self.env[node.target.id] = self.expr_taint(node.value) if node.value else None
        if node.value:
            self.visit(node.value)

    def visit_Call(self, node: ast.Call) -> None:
        name = dotted(node.func)
        is_deserializer = name in SINKS or name in {"yaml.safe_load", "json.load", "json.loads"}
        if name in SERIALIZERS:
            self.boundaries.append({"call": name, "line": node.lineno, "column": node.col_offset + 1, "kind": "deserialize" if is_deserializer else "serialize"})
        risky_sink = name in SINKS and name not in SAFE_YAML
        if risky_sink or name.split(".")[-1] in {"load", "loads"} and name.split(".")[0] in {"pickle", "dill", "joblib", "yaml"}:
            taint = next((self.expr_taint(a) for a in node.args if self.expr_taint(a)), None)
            unsafe = name in {"pickle.load", "pickle.loads", "dill.load", "dill.loads", "joblib.load", "yaml.unsafe_load"}
            severity = "high" if unsafe else "medium"
            if taint:
                severity = "critical" if unsafe else "high"
            if not any(fnmatch.fnmatch(self.filename, p) or fnmatch.fnmatch(name, p) for p in self.allowlist):
                guidance = "Use a non-executable format such as JSON for untrusted data."
                if name.startswith("yaml."):
                    guidance = "Use yaml.safe_load for untrusted YAML."
                self.findings.append({"rule": "untrusted-deserialization" if taint else "unsafe-deserialization", "severity": severity, "message": f"{name} deserializes data" + (" derived from an untrusted source" if taint else ""), "recommendation": guidance, "file": self.filename, "line": node.lineno, "column": node.col_offset + 1, "end_line": getattr(node, "end_lineno", node.lineno), "end_column": getattr(node, "end_col_offset", node.col_offset + 1) + 1, "call": name, "evidence": ([{"source": taint[0], "line": taint[1]}, {"sink": name, "line": node.lineno}] if taint else [{"sink": name, "line": node.lineno}]), "function": ".".join(self.functions) or None})
        self.generic_visit(node)


def analyze_source(source: str, filename: str = "<memory>", allowlist: list[str] | None = None) -> dict[str, Any]:
    try:
        tree = ast.parse(source, filename=filename)
    except SyntaxError as exc:
        return {"findings": [], "boundaries": [], "parse_error": {"file": filename, "line": exc.lineno, "column": exc.offset, "message": exc.msg}}
    analyzer = Analyzer(source, filename, allowlist)
    analyzer.visit(tree)
    return {"findings": analyzer.findings, "boundaries": analyzer.boundaries, "parse_error": None}


def analyze_path(path: str | Path, exclude: list[str] | None = None, allowlist: list[str] | None = None) -> dict[str, Any]:
    root = Path(path)
    if root.is_file():
        files = [root]
    elif root.is_dir():
        files = sorted(p for p in root.rglob("*.py") if not any(fnmatch.fnmatch(p.as_posix(), pat) or fnmatch.fnmatch(p.relative_to(root).as_posix(), pat) for pat in (exclude or [])))
    else:
        return {"files_scanned": 0, "boundaries": 0, "findings": [], "parse_errors": [{"file": root.as_posix(), "message": "Path does not exist"}], "summary": {"critical": 0, "high": 0, "medium": 0}}
    results = []
    for file in files:
        try:
            data = analyze_source(file.read_text(encoding="utf-8"), file.as_posix(), allowlist)
        except (OSError, UnicodeError) as exc:
            data = {"findings": [], "boundaries": [], "parse_error": {"file": file.as_posix(), "message": str(exc)}}
        results.append(data)
    findings = [finding for result in results for finding in result["findings"]]
    return {"files_scanned": len(files), "boundaries": sum(len(r["boundaries"]) for r in results), "findings": findings, "parse_errors": [r["parse_error"] for r in results if r["parse_error"]], "summary": {"critical": sum(f["severity"] == "critical" for f in findings), "high": sum(f["severity"] == "high" for f in findings), "medium": sum(f["severity"] == "medium" for f in findings)}}
