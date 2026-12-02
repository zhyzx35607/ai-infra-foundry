"""Path-sensitive abstract interpretation for selected async resources."""

from __future__ import annotations

import ast
from dataclasses import dataclass, field
from typing import Any


def default_config() -> dict[str, Any]:
    return {
        "acquisitions": {
            "open_connection": {"resource": "connection", "cleanup": ["close", "wait_closed"]},
            "open": {"resource": "stream", "cleanup": ["close", "aclose"]},
            "acquire": {"resource": "lock", "cleanup": ["release"]},
            "connect": {"resource": "client", "cleanup": ["close", "aclose"]},
            "ClientSession": {"resource": "client", "cleanup": ["close"]},
        },
        "cleanup": {"close": ["close", "aclose"], "release": ["release"]},
        "max_paths": 256,
    }


@dataclass
class Resource:
    name: str
    kind: str
    line: int
    column: int
    cleanups: set[str]
    confidence: str = "definite"


@dataclass
class State:
    aliases: dict[str, str] = field(default_factory=dict)
    live: dict[str, Resource] = field(default_factory=dict)
    uncertain: set[str] = field(default_factory=set)
    exits: list[tuple[str, int, str]] = field(default_factory=list)

    def copy(self) -> State:
        return State(dict(self.aliases), dict(self.live), set(self.uncertain), list(self.exits))


class Analyzer:
    def __init__(self, source: str, filename: str, config: dict[str, Any]) -> None:
        self.source = source
        self.filename = filename
        self.config = config
        self.acquisitions = config.get("acquisitions", {})
        self.generic_cleanup = config.get("cleanup", {})
        self.max_paths = int(config.get("max_paths", 256))
        self.findings: list[dict[str, Any]] = []
        self.serial = 0

    def run(self) -> dict[str, Any]:
        try:
            tree = ast.parse(self.source, filename=self.filename)
        except SyntaxError as exc:
            raise ValueError(f"{self.filename}:{exc.lineno}:{exc.offset}: {exc.msg}") from exc
        for node in ast.walk(tree):
            if isinstance(node, ast.AsyncFunctionDef):
                self._function(node)
        self.findings.sort(key=lambda f: (f["location"]["line"], f["location"]["column"], f["resource"]))
        return {"schema_version": 1, "file": self.filename, "findings": self.findings}

    def _function(self, node: ast.AsyncFunctionDef) -> None:
        states = self._block(node.body, [State()])
        for state in states:
            if not state.exits:
                state.exits.append(("fallthrough", node.end_lineno or node.lineno, "normal"))
            self._report(state)

    def _block(self, statements: list[ast.stmt], states: list[State]) -> list[State]:
        for statement in statements:
            active: list[State] = []
            completed: list[State] = []
            for state in states:
                if state.exits:
                    completed.append(state)
                else:
                    active.extend(self._statement(statement, state))
            states = (completed + active)[: self.max_paths]
        return states

    def _statement(self, node: ast.stmt, state: State) -> list[State]:
        if isinstance(node, ast.If):
            return self._block(node.body, [state.copy()]) + self._block(node.orelse, [state.copy()])
        if isinstance(node, (ast.Return, ast.Raise)):
            kind = "return" if isinstance(node, ast.Return) else "raise"
            state.exits.append((kind, node.lineno, "normal"))
            return [state]
        if isinstance(node, ast.Try):
            body_states = self._block(node.body, [state.copy()])
            branches = list(body_states)
            if node.handlers:
                exceptional = [state.copy()]
                for handler in node.handlers:
                    branches.extend(self._block(handler.body, [item.copy() for item in exceptional]))
            if node.orelse:
                normal = [item for item in branches if not item.exits]
                exited = [item for item in branches if item.exits]
                branches = self._block(node.orelse, normal) + exited
            if node.finalbody:
                finalized: list[State] = []
                for branch in branches:
                    prior_exits = branch.exits
                    branch.exits = []
                    for result in self._block(node.finalbody, [branch]):
                        if not result.exits:
                            result.exits.extend(prior_exits)
                        finalized.append(result)
                branches = finalized
            return branches
        if isinstance(node, (ast.With, ast.AsyncWith)):
            entered: list[State] = []
            for item in node.items:
                call = item.context_expr
                for target in (item.optional_vars,):
                    if isinstance(target, ast.Name):
                        self.serial += 1
                        key = f"ctx{self.serial}"
                        method = "__aexit__" if isinstance(node, ast.AsyncWith) else "__exit__"
                        state.live[key] = Resource(key, "context-managed", call.lineno, call.col_offset, {method})
                        state.aliases[target.id] = key
                entered.append(state)
            results = self._block(node.body, entered)
            for result in results:
                for key, resource in list(result.live.items()):
                    if resource.kind == "context-managed":
                        result.live.pop(key, None)
            return results
        if isinstance(node, (ast.Assign, ast.AnnAssign, ast.AugAssign, ast.Expr)):
            value = node.value
            targets = node.targets if isinstance(node, ast.Assign) else [node.target] if hasattr(node, "target") else []
            self._expression(value, state, targets)
            return [state]
        if isinstance(node, (ast.For, ast.AsyncFor, ast.While)):
            body = self._block(node.body, [state.copy()])
            return [state] + [item for item in body if item.exits]
        return [state]

    def _expression(self, node: ast.expr, state: State, targets: list[ast.expr]) -> None:
        if isinstance(node, ast.Call):
            method = node.func.attr if isinstance(node.func, ast.Attribute) else node.func.id if isinstance(node.func, ast.Name) else ""
            if method in self.acquisitions:
                summary = self.acquisitions[method]
                self.serial += 1
                key = f"resource{self.serial}"
                target_name = targets[0].id if targets and isinstance(targets[0], ast.Name) else None
                ambiguous = target_name is None or (isinstance(node.func, ast.Attribute) and not isinstance(node.func.value, ast.Name))
                resource = Resource(target_name or key, summary["resource"], node.lineno, node.col_offset,
                                    set(summary["cleanup"]), "uncertain" if ambiguous else "definite")
                state.live[key] = resource
                if target_name:
                    state.aliases[target_name] = key
                    if ambiguous:
                        state.uncertain.add(key)
            elif isinstance(node.func, ast.Attribute):
                receiver = node.func.value
                if isinstance(receiver, ast.Name):
                    key = state.aliases.get(receiver.id)
                    if key in state.live:
                        resource = state.live[key]
                        if method in resource.cleanups or method in self.generic_cleanup.get(method, []):
                            state.live.pop(key, None)
                else:
                    for key, resource in state.live.items():
                        if method in resource.cleanups:
                            state.uncertain.add(key)
        elif isinstance(node, ast.Name) and targets and isinstance(targets[0], ast.Name):
            key = state.aliases.get(node.id)
            if key:
                state.aliases[targets[0].id] = key
                state.uncertain.add(key)
        elif isinstance(node, ast.Await):
            self._expression(node.value, state, targets)
            # Await can suspend, but cleanup context managers and finally blocks own
            # cancellation propagation. Exit paths are modeled at explicit exits.
        elif isinstance(node, ast.NamedExpr):
            self._expression(node.value, state, [node.target])

    def _report(self, state: State) -> None:
        for key, resource in state.live.items():
            exits = state.exits or [("fallthrough", resource.line, "normal")]
            for kind, line, sensitivity in exits:
                confidence = "uncertain" if resource.confidence == "uncertain" or key in state.uncertain else "definite"
                finding = {
                    "rule": "async-resource-leak",
                    "confidence": confidence,
                    "resource": resource.name,
                    "kind": resource.kind,
                    "location": {"file": self.filename, "line": resource.line, "column": resource.column},
                    "exit": {"kind": kind, "line": line, "sensitivity": sensitivity},
                    "path": [{"event": "acquire", "line": resource.line}, {"event": "exit", "line": line}],
                }
                self.findings.append(finding)


def analyze_source(source: str, filename: str = "<memory>", config: dict[str, Any] | None = None) -> dict[str, Any]:
    return Analyzer(source, filename, config or default_config()).run()
