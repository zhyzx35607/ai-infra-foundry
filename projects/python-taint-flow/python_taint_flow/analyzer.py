"""AST-only taint analysis with bounded function interpretation."""
from __future__ import annotations

import ast
import json
from pathlib import Path
from typing import Any

DEFAULT_POLICY = Path(__file__).with_name("policy.json")
MAX_SOURCE_BYTES = 1_000_000


def load_policy(path: str | Path | None = None) -> dict[str, Any]:
    policy_path = Path(path) if path else DEFAULT_POLICY
    try:
        data = json.loads(policy_path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, json.JSONDecodeError) as exc:
        raise ValueError(f"cannot read policy: {exc}") from exc
    if not isinstance(data, dict) or data.get("version") != 1:
        raise ValueError("policy must be a JSON object with version 1")
    for key in ("sources", "sanitizers", "sinks"):
        if not isinstance(data.get(key), list) or not all(isinstance(item, str) for item in data[key]):
            raise ValueError(f"policy field {key!r} must be a list of strings")
    if "severity" in data and data["severity"] not in {"critical", "high", "medium", "low"}:
        raise ValueError("policy severity must be critical, high, medium, or low")
    return data


def dotted(node: ast.AST) -> str:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        prefix = dotted(node.value)
        return f"{prefix}.{node.attr}" if prefix else node.attr
    return ""


class Engine:
    def __init__(self, tree: ast.Module, filename: str, policy: dict[str, Any], max_depth: int, max_steps: int):
        self.tree, self.filename, self.policy = tree, filename, policy
        self.max_depth, self.remaining_steps = max_depth, max_steps
        self.budget_reported = False
        self.functions: dict[str, ast.FunctionDef | ast.AsyncFunctionDef] = {}
        self.findings: list[dict[str, Any]] = []
        self.diagnostics: list[dict[str, Any]] = []
        self.stack: list[str] = []

    def tick(self, node: ast.AST) -> bool:
        self.remaining_steps -= 1
        if self.remaining_steps < 0:
            if not self.budget_reported:
                self.budget_reported = True
                self.diagnostics.append({"kind": "analysis_budget", "file": self.filename, "line": getattr(node, "lineno", 1), "message": "statement budget exhausted"})
            return False
        return True

    @staticmethod
    def merge(*values: list[dict[str, Any]] | None) -> list[dict[str, Any]]:
        merged: list[dict[str, Any]] = []
        seen: set[tuple[str, int]] = set()
        for value in values:
            for flow in value or []:
                key = (flow["source"], flow["source_location"]["line"])
                if key not in seen:
                    seen.add(key)
                    merged.append(flow)
        return merged

    def expr(self, node: ast.AST | None, env: dict[str, list[dict[str, Any]]], depth: int) -> list[dict[str, Any]] | None:
        if node is None:
            return None
        if isinstance(node, ast.Name):
            return env.get(node.id)
        if isinstance(node, ast.Call):
            name = dotted(node.func)
            args = [self.expr(arg, env, depth) for arg in node.args]
            if name in self.policy["sources"]:
                source = {"source": name, "source_location": {"file": self.filename, "line": node.lineno, "column": node.col_offset + 1}, "path": [{"kind": "source", "call": name, "line": node.lineno, "column": node.col_offset + 1}]}
                return [source]
            if name in self.policy["sanitizers"]:
                return None
            if name in self.policy["sinks"]:
                taint = self.merge(*args)
                for flow in taint:
                    key = (name, node.lineno, flow["source"], flow["source_location"]["line"])
                    if not any((f["sink"], f["sink_location"]["line"], f["source"], f["source_location"]["line"]) == key for f in self.findings):
                        self.findings.append({"source": flow["source"], "source_location": flow["source_location"], "sink": name, "sink_location": {"file": self.filename, "line": node.lineno, "column": node.col_offset + 1}, "path": flow["path"] + [{"kind": "sink", "call": name, "line": node.lineno, "column": node.col_offset + 1}], "confidence": "medium" if any(d.get("kind") in {"unsupported", "recursion_limit", "analysis_budget"} for d in self.diagnostics) else "high", "diagnostics": []})
                        self.findings[-1]["severity"] = self.policy.get("severity", "high")
                return None
            fn = self.functions.get(name)
            if fn is not None:
                if name in self.stack or depth >= self.max_depth:
                    self.diagnostics.append({"kind": "recursion_limit", "file": self.filename, "line": node.lineno, "function": name, "message": "function expansion stopped at recursion/depth bound"})
                    return self.merge(*args)
                params = [*fn.args.posonlyargs, *fn.args.args]
                local = dict(env)
                for index, param in enumerate(params):
                    local[param.arg] = [
                        {**flow, "path": flow["path"] + [{"kind": "parameter", "function": name, "name": param.arg, "line": node.lineno, "column": node.col_offset + 1}]}
                        for flow in (args[index] if index < len(args) else []) or []
                    ]
                for index, param in enumerate(fn.args.kwonlyargs):
                    keyword = next((kw.value for kw in node.keywords if kw.arg == param.arg), None)
                    keyword_flows = self.expr(keyword, env, depth) if keyword else None
                    local[param.arg] = [
                        {**flow, "path": flow["path"] + [{"kind": "parameter", "function": name, "name": param.arg, "line": node.lineno, "column": node.col_offset + 1}]}
                        for flow in keyword_flows or []
                    ]
                self.stack.append(name)
                returned = self.block(fn.body, local, depth + 1)
                self.stack.pop()
                return [
                    {**flow, "path": flow["path"] + [{"kind": "return", "function": name, "line": node.lineno, "column": node.col_offset + 1}]}
                    for flow in returned or []
                ] or None
            return self.merge(*args)
        if isinstance(node, ast.IfExp):
            return self.merge(self.expr(node.body, env, depth), self.expr(node.orelse, env, depth), self.expr(node.test, env, depth))
        if isinstance(node, (ast.Constant, ast.Lambda)):
            return None
        if isinstance(node, (ast.ListComp, ast.SetComp, ast.DictComp, ast.GeneratorExp, ast.Await, ast.Yield, ast.YieldFrom, ast.NamedExpr)):
            self.diagnostics.append({"kind": "unsupported", "file": self.filename, "line": getattr(node, "lineno", 1), "feature": type(node).__name__, "message": "expression flow is approximated from its child expressions"})
        return self.merge(*(self.expr(child, env, depth) for child in ast.iter_child_nodes(node)))

    def assign(self, target: ast.AST, value: list[dict[str, Any]] | None, env: dict[str, list[dict[str, Any]]]) -> None:
        if isinstance(target, ast.Name):
            env[target.id] = [
                {**flow, "path": flow["path"] + [{"kind": "assignment", "name": target.id, "line": target.lineno, "column": target.col_offset + 1}]}
                for flow in value or []
            ]
        elif isinstance(target, (ast.Tuple, ast.List)):
            for item in target.elts:
                self.assign(item, value, env)

    def block(self, statements: list[ast.stmt], env: dict[str, list[dict[str, Any]]], depth: int) -> list[dict[str, Any]] | None:
        returned = None
        for stmt in statements:
            if not self.tick(stmt):
                break
            if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
                self.functions[stmt.name] = stmt
            elif isinstance(stmt, ast.Assign):
                value = self.expr(stmt.value, env, depth)
                for target in stmt.targets:
                    self.assign(target, value, env)
            elif isinstance(stmt, ast.AnnAssign):
                self.assign(stmt.target, self.expr(stmt.value, env, depth), env)
            elif isinstance(stmt, ast.AugAssign):
                self.assign(stmt.target, self.merge(env.get(stmt.target.id) if isinstance(stmt.target, ast.Name) else None, self.expr(stmt.value, env, depth)), env)
            elif isinstance(stmt, ast.Expr):
                self.expr(stmt.value, env, depth)
            elif isinstance(stmt, ast.Return):
                returned = self.merge(returned, self.expr(stmt.value, env, depth))
                break
            elif isinstance(stmt, ast.If):
                self.expr(stmt.test, env, depth)
                left, right = dict(env), dict(env)
                left_return = self.block(stmt.body, left, depth)
                right_return = self.block(stmt.orelse, right, depth)
                for key in left.keys() | right.keys():
                    env[key] = self.merge(left.get(key), right.get(key)) or []
                returned = self.merge(returned, left_return, right_return)
            elif isinstance(stmt, (ast.For, ast.AsyncFor, ast.While)):
                self.diagnostics.append({"kind": "unsupported", "file": self.filename, "line": stmt.lineno, "feature": type(stmt).__name__, "message": "loop body analyzed once"})
                body_env = dict(env)
                self.block(stmt.body, body_env, depth)
                for key, val in body_env.items():
                    env[key] = self.merge(env.get(key), val) or []
                self.block(stmt.orelse, env, depth)
            elif isinstance(stmt, (ast.Try, ast.With, ast.AsyncWith)):
                self.diagnostics.append({"kind": "unsupported", "file": self.filename, "line": stmt.lineno, "feature": type(stmt).__name__, "message": "nested control-flow analyzed conservatively"})
                self.block(stmt.body, env, depth)
                for handler in getattr(stmt, "handlers", []):
                    self.block(handler.body, env, depth)
                self.block(getattr(stmt, "orelse", []), env, depth)
                self.block(getattr(stmt, "finalbody", []), env, depth)
        return returned

    def run(self) -> dict[str, Any]:
        self.block(self.tree.body, {}, 0)
        for finding in self.findings:
            if self.diagnostics:
                finding["confidence"] = "medium"
                finding["diagnostics"] = list(self.diagnostics)
        return {"findings": self.findings, "diagnostics": self.diagnostics, "parse_error": None}


def analyze_source(source: str, filename: str = "<memory>", policy: dict[str, Any] | None = None, max_depth: int = 12, max_steps: int = 10000) -> dict[str, Any]:
    if len(source.encode("utf-8", errors="replace")) > MAX_SOURCE_BYTES:
        return {"findings": [], "diagnostics": [{"kind": "input_limit", "file": filename, "message": "source exceeds one megabyte"}], "parse_error": None}
    try:
        tree = ast.parse(source, filename=filename)
    except SyntaxError as exc:
        return {"findings": [], "diagnostics": [], "parse_error": {"file": filename, "line": exc.lineno, "column": exc.offset, "message": exc.msg}}
    return Engine(tree, filename, policy or load_policy(), max_depth, max_steps).run()


def analyze_path(path: str | Path, policy_path: str | Path | None = None, max_depth: int = 12, max_steps: int = 10000) -> dict[str, Any]:
    root = Path(path)
    policy = load_policy(policy_path)
    paths = [root] if root.is_file() else sorted(root.rglob("*.py"))
    results = []
    for file in paths:
        try:
            if file.stat().st_size > MAX_SOURCE_BYTES:
                results.append({"findings": [], "diagnostics": [{"kind": "input_limit", "file": file.as_posix(), "message": "source exceeds one megabyte"}], "parse_error": None})
                continue
            results.append(analyze_source(file.read_text(encoding="utf-8"), file.as_posix(), policy, max_depth, max_steps))
        except (OSError, UnicodeError) as exc:
            results.append({"findings": [], "diagnostics": [{"kind": "read_error", "file": file.as_posix(), "message": str(exc)}], "parse_error": None})
    return {"files_scanned": len(paths), "findings": [f for result in results for f in result["findings"]], "diagnostics": [d for result in results for d in result["diagnostics"]], "parse_errors": [r["parse_error"] for r in results if r["parse_error"]]}
