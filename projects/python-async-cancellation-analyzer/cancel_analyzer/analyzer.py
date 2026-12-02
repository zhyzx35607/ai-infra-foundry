"""Bounded, source-located analysis of cancellation handling in Python ASTs."""

from __future__ import annotations

import ast
from dataclasses import dataclass
from pathlib import Path
from typing import Any

_CANCEL_NAMES = {"CancelledError", "asyncio.CancelledError"}
_TASK_CALLS = {"create_task", "ensure_future", "Task"}
_SHIELD_CALLS = {"shield", "wait_for", "timeout"}
_MAX_PATH = 12


@dataclass
class Flow:
    state: str = "clear"
    evidence: tuple[dict[str, Any], ...] = ()


def _name(node: ast.AST | None) -> str:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        prefix = _name(node.value)
        return f"{prefix}.{node.attr}" if prefix else node.attr
    return ""


def _loc(node: ast.AST, kind: str, detail: str) -> dict[str, Any]:
    return {"line": getattr(node, "lineno", 1), "kind": kind, "detail": detail}


class Analyzer:
    def __init__(self, source: str, filename: str) -> None:
        self.source = source
        self.filename = filename
        self.findings: list[dict[str, Any]] = []
        self.diagnostics: list[dict[str, Any]] = []
        self.functions: dict[str, ast.AsyncFunctionDef] = {}
        self.tasks: list[dict[str, Any]] = []
        self.awaits: list[dict[str, Any]] = []
        self._functions: list[str] = []

    def run(self, tree: ast.Module) -> dict[str, Any]:
        self._index(tree)
        for node in ast.walk(tree):
            if isinstance(node, (ast.AsyncFunctionDef, ast.FunctionDef)):
                self._functions.append(node.name)
                self._block(node.body, [Flow()], node.name)
                self._functions.pop()
        return {"file": self.filename, "findings": sorted(self.findings, key=lambda f: (f["line"], f["kind"], f["message"])),
                "diagnostics": sorted(self.diagnostics, key=lambda d: d["line"]),
                "async_functions": sorted(self.functions), "task_sites": sorted(self.tasks, key=lambda x: x["line"]),
                "awaits": sorted(self.awaits, key=lambda x: x["line"])}

    def _index(self, tree: ast.Module) -> None:
        for node in ast.walk(tree):
            if isinstance(node, ast.AsyncFunctionDef):
                self.functions[node.name] = node
            if isinstance(node, ast.Await):
                call = node.value
                self.awaits.append({"line": node.lineno, "target": _name(call.func) if isinstance(call, ast.Call) else _name(call)})
            if isinstance(node, ast.Call):
                name = _name(node.func)
                short = name.rsplit(".", 1)[-1]
                if short in _TASK_CALLS:
                    self.tasks.append({"line": node.lineno, "call": name, "target": _name(node.args[0]) if node.args else "unknown"})
            if isinstance(node, (ast.Match,)):
                self.diagnostics.append({"line": node.lineno, "message": "match control flow is not modeled"})

    def _finding(self, node: ast.AST, kind: str, message: str, confidence: str, evidence: tuple[dict[str, Any], ...]) -> None:
        path = evidence[-_MAX_PATH:]
        self.findings.append({"line": getattr(node, "lineno", 1), "kind": kind, "message": message,
                              "confidence": confidence, "path": list(path)})

    def _block(self, statements: list[ast.stmt], flows: list[Flow], function: str) -> list[Flow]:
        for stmt in statements:
            if not flows:
                break
            if isinstance(stmt, ast.Try):
                flows = self._try(stmt, flows, function)
            elif isinstance(stmt, ast.If):
                branches = self._block(stmt.body, [Flow(f.state, f.evidence) for f in flows], function)
                branches += self._block(stmt.orelse, [Flow(f.state, f.evidence) for f in flows], function)
                flows = branches
            elif isinstance(stmt, (ast.With, ast.AsyncWith)):
                flows = self._block(stmt.body, flows, function)
            elif isinstance(stmt, (ast.Return, ast.Raise)):
                for flow in flows:
                    if flow.state in {"pending", "deferred"}:
                        self._finding(stmt, "deferred", "cancellation exits after cleanup or unrelated control flow", "medium", flow.evidence + (_loc(stmt, "exit", type(stmt).__name__.lower()),))
                flows = []
            else:
                flows = [self._statement(stmt, flow, function) for flow in flows]
        return flows

    def _try(self, stmt: ast.Try, flows: list[Flow], function: str) -> list[Flow]:
        incoming: list[Flow] = []
        for flow in flows:
            body = self._block(stmt.body, [flow], function)
            incoming.extend(body)
            for node in ast.walk(ast.Module(body=stmt.body, type_ignores=[])):
                if isinstance(node, ast.Await):
                    call = node.value
                    name = _name(call.func) if isinstance(call, ast.Call) else ""
                    if name.rsplit(".", 1)[-1] in _SHIELD_CALLS:
                        self._finding(node, "deferred", "shield-like await can defer cancellation delivery", "medium", flow.evidence + (_loc(node, "shield", name),))
            for handler in stmt.handlers:
                catches = _name(handler.type) if handler.type else "BaseException"
                is_cancel = catches in _CANCEL_NAMES or catches.rsplit(".", 1)[-1] == "CancelledError"
                broad = catches in {"Exception", "BaseException"}
                if not (is_cancel or broad):
                    continue
                caught = Flow("pending", flow.evidence + (_loc(handler, "caught", catches),))
                handled, terminated = self._handler_block(handler.body, caught, function)
                if not handled:
                    continue
                for after, endpoint in handled:
                    if after.state == "pending":
                        self._finding(handler, "swallowed", "cancellation is caught without a visible re-raise", "high" if is_cancel else "medium", after.evidence)
                        after.state = "clear"
                    incoming.append(after)
                incoming.extend(terminated)
        if stmt.finalbody:
            cleaned: list[Flow] = []
            for flow in incoming:
                final = self._block(stmt.finalbody, [Flow(flow.state, flow.evidence + (_loc(stmt, "finally", "cleanup executes before exit"),))], function)
                for after in final:
                    if flow.state in {"pending", "deferred"} and after.state == "clear":
                        after.state = "deferred"
                    cleaned.append(after)
            incoming = cleaned
        return incoming

    def _handler_block(self, statements: list[ast.stmt], flow: Flow, function: str) -> tuple[list[tuple[Flow, ast.AST]], list[Flow]]:
        active = [flow]
        completed: list[tuple[Flow, ast.AST]] = []
        for stmt in statements:
            next_active: list[Flow] = []
            for current in active:
                if isinstance(stmt, ast.Return):
                    completed.append((Flow(current.state, current.evidence + (_loc(stmt, "return", "handler exits without re-raising"),)), stmt))
                elif isinstance(stmt, ast.Raise):
                    if stmt.exc is None:
                        completed.append((Flow("clear", current.evidence + (_loc(stmt, "reraised", "bare raise propagates active exception"),)), stmt))
                    else:
                        completed.append((Flow("clear", current.evidence + (_loc(stmt, "raise", "raises another exception"),)), stmt))
                else:
                    next_active.append(self._statement(stmt, current, function))
            active = next_active
        completed.extend((current, statements[-1]) for current in active if statements)
        return completed, []

    def _statement(self, stmt: ast.stmt, flow: Flow, function: str) -> Flow:
        if isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Await):
            value = stmt.value.value
            return self._await(stmt, value, flow)
        for node in ast.walk(stmt):
            if isinstance(node, ast.Await):
                result = self._await(node, node.value, flow)
                if result.state != flow.state or result.evidence != flow.evidence:
                    return result
        return flow

    def _await(self, stmt: ast.AST, value: ast.AST, flow: Flow) -> Flow:
            name = _name(value.func) if isinstance(value, ast.Call) else ""
            short = name.rsplit(".", 1)[-1]
            if short in _SHIELD_CALLS:
                return Flow("deferred", flow.evidence + (_loc(stmt, "shield", f"await {name} delays cancellation delivery"),))
            target = _name(value.func) if isinstance(value, ast.Call) else _name(value)
            if target in self.functions:
                return Flow(flow.state, flow.evidence + (_loc(stmt, "await", f"awaits local coroutine {target}"),))
            return flow


def analyze_source(source: str, filename: str = "<string>") -> dict[str, Any]:
    try:
        tree = ast.parse(source, filename=filename)
    except SyntaxError as exc:
        return {"file": filename, "findings": [], "diagnostics": [{"line": exc.lineno or 1,
                "column": exc.offset or 0, "message": f"syntax error: {exc.msg}"}],
                "async_functions": [], "task_sites": [], "awaits": []}
    return Analyzer(source, filename).run(tree)


def scan_paths(paths: list[str | Path]) -> dict[str, Any]:
    files: list[Path] = []
    for value in paths:
        path = Path(value)
        if path.is_dir():
            files.extend(sorted(path.rglob("*.py")))
        elif path.suffix == ".py":
            files.append(path)
    unique = sorted({path.resolve() for path in files})
    results = [analyze_source(path.read_text(encoding="utf-8"), str(path)) for path in unique]
    return {"results": results, "findings": [dict(file=r["file"], **f) for r in results for f in r["findings"]],
            "diagnostics": [dict(file=r["file"], **d) for r in results for d in r["diagnostics"]]}
