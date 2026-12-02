"""Bounded intraprocedural analysis for common Python DB-API patterns."""

from __future__ import annotations

import ast
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any


@dataclass(frozen=True)
class Config:
    connection_factories: tuple[str, ...] = ("connect", "sqlite3.connect", "psycopg.connect", "psycopg2.connect")
    cursor_methods: tuple[str, ...] = ("cursor",)
    write_methods: tuple[str, ...] = ("execute", "executemany", "executescript")
    write_sql: tuple[str, ...] = ("INSERT", "UPDATE", "DELETE", "REPLACE", "CREATE", "ALTER", "DROP", "TRUNCATE")


@dataclass
class State:
    aliases: dict[str, str | None] = field(default_factory=dict)
    cursors: dict[str, str | None] = field(default_factory=dict)
    explicit: set[str] = field(default_factory=set)
    uncertain: set[str] = field(default_factory=set)
    retry_depth: int = 0
    task_depth: int = 0

    def copy(self) -> State:
        return State(self.aliases.copy(), self.cursors.copy(), self.explicit.copy(),
                     self.uncertain.copy(), self.retry_depth, self.task_depth)


def _name(node: ast.AST | None) -> str:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        prefix = _name(node.value)
        return f"{prefix}.{node.attr}" if prefix else node.attr
    return ""


def _target(node: ast.expr) -> str | None:
    return node.id if isinstance(node, ast.Name) else None


def _is_write(call: ast.Call, config: Config) -> bool:
    method = _name(call.func).rsplit(".", 1)[-1]
    if method not in config.write_methods:
        return False
    sql = call.args[0] if call.args else None
    if isinstance(sql, ast.Constant) and isinstance(sql.value, str):
        word = sql.value.lstrip().split(None, 1)[0].rstrip("(").upper() if sql.value.strip() else ""
        return word in config.write_sql
    return True


class Analyzer:
    def __init__(self, source: str, filename: str, config: Config) -> None:
        self.source = source
        self.filename = filename
        self.config = config
        self.findings: list[dict[str, Any]] = []
        self._seen: set[tuple[int, str, str]] = set()

    def finding(self, node: ast.AST, kind: str, message: str, confidence: str) -> None:
        key = (getattr(node, "lineno", 1), kind, message)
        if key in self._seen:
            return
        self._seen.add(key)
        self.findings.append({"line": key[0], "column": getattr(node, "col_offset", 0), "kind": kind,
                              "message": message, "confidence": confidence})

    def run(self, tree: ast.Module) -> dict[str, Any]:
        self.block(tree.body, State())
        self.findings.sort(key=lambda item: (item["line"], item["column"], item["kind"], item["message"]))
        return {"file": self.filename, "findings": self.findings}

    def block(self, statements: list[ast.stmt], state: State) -> State:
        for statement in statements:
            state = self.statement(statement, state)
        return state

    def statement(self, node: ast.stmt, state: State) -> State:
        state = state.copy()
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            # Analyze each function independently with fresh local identities.
            self.block(node.body, State())
        elif isinstance(node, (ast.Assign, ast.AnnAssign)):
            value = node.value
            targets = node.targets if isinstance(node, ast.Assign) else [node.target]
            if value is not None:
                self.expression(value, state)
                identity = self.identity(value, state)
                for target in targets:
                    name = _target(target) if isinstance(target, ast.expr) else None
                    if name:
                        if identity is not None:
                            state.aliases[name] = identity
                            state.cursors.pop(name, None)
                        elif isinstance(value, ast.Name):
                            if value.id in state.aliases:
                                state.aliases[name] = state.aliases[value.id]
                            elif value.id in state.cursors:
                                state.cursors.pop(name, None)
                                state.cursors[name] = state.cursors[value.id]
                        elif isinstance(value, ast.Call) and _name(value.func).rsplit(".", 1)[-1] in self.config.cursor_methods:
                            state.cursors[name] = self.connection(value.func.value, state) if isinstance(value.func, ast.Attribute) else None
                        elif isinstance(value, ast.Call) and self._factory(_name(value.func)):
                            state.aliases[name] = f"conn@{value.lineno}"
                        elif name in state.aliases or name in state.cursors:
                            state.aliases.pop(name, None)
                            state.cursors.pop(name, None)
                            state.uncertain.add(name)
                            self.finding(node, "unresolved-alias", f"assignment to {name} has an unsupported alias source", "low")
        elif isinstance(node, ast.Expr):
            self.expression(node.value, state)
        elif isinstance(node, (ast.With, ast.AsyncWith)):
            nested = state.copy()
            for item in node.items:
                expr = item.context_expr
                if isinstance(expr, ast.Call) and _name(expr.func).rsplit(".", 1)[-1] == "cursor":
                    identity = self.connection(expr.func.value, nested)
                    if item.optional_vars and isinstance(item.optional_vars, ast.Name):
                        nested.cursors[item.optional_vars.id] = identity
                elif isinstance(expr, ast.Call) and _name(expr.func).rsplit(".", 1)[-1] in {"transaction", "begin"}:
                    identity = self.connection(expr.func.value, nested)
                    if identity:
                        nested.explicit.add(identity)
                elif isinstance(expr, ast.Name):
                    identity = self.connection(expr, nested)
                    if identity:
                        nested.explicit.add(identity)
                elif isinstance(expr, ast.Name) and expr.id in nested.aliases and item.optional_vars:
                    name = _target(item.optional_vars)
                    if name:
                        nested.aliases[name] = nested.aliases.get(expr.id)
            self.block(node.body, nested)
        elif isinstance(node, ast.Try):
            retry = any(isinstance(n, ast.Call) and _name(n.func).rsplit(".", 1)[-1] in {"retry", "Retry"}
                        for n in ast.walk(node))
            nested = state.copy()
            nested.retry_depth += int(retry)
            self.block(node.body, nested)
            for handler in node.handlers:
                self.block(handler.body, nested.copy())
            self.block(node.orelse, nested.copy())
            self.block(node.finalbody, nested.copy())
        elif isinstance(node, ast.If):
            self.expression(node.test, state)
            if state.aliases and (self._rebinds_handle(node.body, state) or self._rebinds_handle(node.orelse, state)):
                self.finding(node, "unresolved-control-flow", "database alias state may differ across conditional branches", "low")
            self.block(node.body, state.copy())
            self.block(node.orelse, state.copy())
        elif isinstance(node, (ast.For, ast.AsyncFor, ast.While)):
            if isinstance(node, ast.While):
                self.expression(node.test, state)
            else:
                self.expression(node.iter, state)
            loop = state.copy()
            iteration = node.iter if isinstance(node, (ast.For, ast.AsyncFor)) else None
            if isinstance(iteration, ast.Call) and _name(iteration.func).rsplit(".", 1)[-1] in {"retry", "Retry", "retrying"}:
                loop.retry_depth += 1
            if isinstance(node, ast.AsyncFor):
                loop.task_depth += 1
            self.block(node.body, loop)
            self.block(node.orelse, state.copy())
        else:
            for child in ast.iter_child_nodes(node):
                if isinstance(child, ast.expr):
                    self.expression(child, state)
                elif isinstance(child, ast.stmt):
                    self.statement(child, state)
        return state

    def expression(self, node: ast.expr, state: State) -> None:
        if isinstance(node, ast.Call):
            full = _name(node.func)
            short = full.rsplit(".", 1)[-1]
            if short in {"create_task", "ensure_future", "TaskGroup"}:
                for arg in node.args:
                    for candidate in ast.walk(arg):
                        if isinstance(candidate, ast.Name) and (candidate.id in state.aliases or candidate.id in state.cursors):
                            self.finding(node, "async-connection-reuse", f"database handle {candidate.id} crosses a task boundary", "high")
            if short in {"commit", "rollback"}:
                identity = self.connection(node.func.value, state) if isinstance(node.func, ast.Attribute) else None
                if identity and state.retry_depth:
                    self.finding(node, "commit-in-retry", "transaction boundary occurs inside a retry region", "high")
            if _is_write(node, self.config):
                identity = self.connection(node.func.value, state) if isinstance(node.func, ast.Attribute) else None
                if identity and identity not in state.explicit:
                    self.finding(node, "write-outside-transaction", "database write is not enclosed by a recognized explicit transaction", "high")
                elif identity is None:
                    self.finding(node, "unresolved-connection", "write receiver could not be resolved to a connection", "low")
                if isinstance(node.func, ast.Attribute) and isinstance(node.func.value, ast.Name):
                    receiver = node.func.value.id
                    if receiver in state.cursors and state.cursors[receiver] is None:
                        self.finding(node, "unresolved-alias", "cursor connection alias is unresolved", "low")
            for arg in node.args:
                self.expression(arg, state)
            for keyword in node.keywords:
                self.expression(keyword.value, state)
        elif isinstance(node, ast.Await):
            if isinstance(node.value, ast.Call):
                for arg in node.value.args:
                    if isinstance(arg, ast.Name) and (arg.id in state.aliases or arg.id in state.cursors):
                        self.finding(node, "async-connection-reuse", f"database handle {arg.id} is passed across await", "medium")
            self.expression(node.value, state)
        elif isinstance(node, ast.Lambda):
            return
        else:
            for child in ast.iter_child_nodes(node):
                if isinstance(child, ast.expr):
                    self.expression(child, state)

    def identity(self, node: ast.expr, state: State) -> str | None:
        if isinstance(node, ast.Name):
            return state.aliases.get(node.id)
        if isinstance(node, ast.Call) and self._factory(_name(node.func)):
            return f"conn@{node.lineno}"
        return None

    def connection(self, node: ast.expr, state: State) -> str | None:
        if isinstance(node, ast.Name):
            return state.aliases.get(node.id) or state.cursors.get(node.id)
        return self.identity(node, state)

    def _factory(self, name: str) -> bool:
        return name in self.config.connection_factories or name.rsplit(".", 1)[-1] in self.config.connection_factories

    @staticmethod
    def _rebinds_handle(statements: list[ast.stmt], state: State) -> bool:
        handles = set(state.aliases) | set(state.cursors)
        return any(isinstance(node, ast.Name) and isinstance(node.ctx, ast.Store) and node.id in handles
                   for statement in statements for node in ast.walk(statement))


def analyze_source(source: str, filename: str = "<string>", config: Config | None = None) -> dict[str, Any]:
    try:
        tree = ast.parse(source, filename=filename)
    except SyntaxError as exc:
        return {"file": filename, "findings": [], "diagnostics": [{"line": exc.lineno or 1,
                "column": exc.offset or 0, "message": f"syntax error: {exc.msg}"}]}
    result = Analyzer(source, filename, config or Config()).run(tree)
    result["diagnostics"] = []
    return result


def scan_paths(paths: list[str | Path], config: Config | None = None) -> dict[str, Any]:
    files: list[Path] = []
    for item in paths:
        path = Path(item)
        if path.is_dir():
            files.extend(path.rglob("*.py"))
        elif path.suffix == ".py":
            files.append(path)
    results = [analyze_source(path.read_text(encoding="utf-8"), str(path), config)
               for path in sorted({path.resolve() for path in files})]
    return {"results": results, "findings": [dict(file=r["file"], **finding)
            for r in results for finding in r["findings"]],
            "diagnostics": [dict(file=r["file"], **diagnostic)
            for r in results for diagnostic in r["diagnostics"]]}
