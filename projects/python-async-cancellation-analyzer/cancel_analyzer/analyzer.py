"""Bounded, source-located analysis of cancellation handling in Python ASTs."""

from __future__ import annotations

import ast
import json
from collections.abc import Iterable
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

_TASK_CALLS = {"create_task", "ensure_future", "Task"}
_SHIELD_CALLS = {"shield", "wait_for", "timeout", "timeout_at"}
_MAX_PATH = 12
_MAX_SUMMARY_DEPTH = 12
_MAX_HANDLER_PATHS = 64


@dataclass
class FunctionInfo:
    node: ast.AsyncFunctionDef
    name: str
    qualified_name: str
    awaits: list[tuple[ast.Await, str | None]] = field(default_factory=list)
    task_targets: dict[str, str] = field(default_factory=dict)
    summary: set[str] = field(default_factory=set)


def _name(node: ast.AST | None) -> str:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        prefix = _name(node.value)
        return f"{prefix}.{node.attr}" if prefix else node.attr
    return ""


def _call_target(node: ast.AST) -> str:
    if isinstance(node, ast.Call):
        return _name(node.func)
    return _name(node)


def _loc(node: ast.AST, kind: str, detail: str) -> dict[str, Any]:
    return {
        "line": getattr(node, "lineno", 1),
        "column": getattr(node, "col_offset", 0),
        "kind": kind,
        "detail": detail,
    }


def _exception_type_name(node: ast.AST | None) -> str:
    if node is None:
        return "BaseException"
    if isinstance(node, ast.Tuple):
        return ", ".join(_exception_type_name(item) for item in node.elts)
    return _name(node) or "unknown"


def _scope_nodes(node: ast.AST) -> Iterable[ast.AST]:
    """Walk one lexical scope without attributing nested definitions to it."""
    yield node
    for child in ast.iter_child_nodes(node):
        if isinstance(child, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda, ast.ClassDef)):
            continue
        yield from _scope_nodes(child)


def _qualified_functions(tree: ast.Module) -> list[tuple[ast.AsyncFunctionDef, str]]:
    functions: list[tuple[ast.AsyncFunctionDef, str]] = []

    def visit(node: ast.AST, prefix: tuple[str, ...]) -> None:
        for child in ast.iter_child_nodes(node):
            if isinstance(child, ast.AsyncFunctionDef):
                qualified = ".".join((*prefix, child.name))
                functions.append((child, qualified))
                visit(child, (*prefix, child.name))
            elif isinstance(child, (ast.FunctionDef, ast.ClassDef)):
                visit(child, (*prefix, child.name))
            else:
                visit(child, prefix)

    visit(tree, ())
    return functions


def _handler_catches_cancellation(
    handler: ast.ExceptHandler, cancellation_aliases: set[str]
) -> tuple[bool, bool]:
    """Return (catches cancellation, explicitly names CancelledError)."""
    def catches(node: ast.AST | None) -> tuple[bool, bool]:
        if node is None:
            return True, False
        if isinstance(node, ast.Tuple):
            items = [catches(item) for item in node.elts]
            return any(item[0] for item in items), any(item[1] for item in items)
        name = _name(node)
        short = name.rsplit(".", 1)[-1]
        if short == "CancelledError" or name in cancellation_aliases:
            return True, True
        if short == "BaseException":
            return True, False
        # asyncio.CancelledError has derived from BaseException since Python 3.8.
        return False, False

    return catches(handler.type)


def _raised_cancellation(
    node: ast.Raise, handler_name: str | None, cancellation_aliases: set[str]
) -> bool:
    if node.exc is None:
        return True
    value = node.exc
    if isinstance(value, ast.Call):
        value = value.func
    name = _name(value)
    return (
        name.rsplit(".", 1)[-1] == "CancelledError"
        or name in cancellation_aliases
        or bool(handler_name and name == handler_name)
    )


class Analyzer:
    def __init__(self, filename: str) -> None:
        self.filename = filename
        self.findings: list[dict[str, Any]] = []
        self.diagnostics: list[dict[str, Any]] = []
        self.functions: list[FunctionInfo] = []
        self.task_sites: list[dict[str, Any]] = []
        self.await_sites: list[dict[str, Any]] = []
        self.cancellation_handlers: list[dict[str, Any]] = []
        self.cancellation_aliases: set[str] = {"CancelledError"}
        self.task_call_names = set(_TASK_CALLS)
        self.shield_call_names = set(_SHIELD_CALLS)
        self._diagnostic_keys: set[tuple[int, str]] = set()

    def run(self, tree: ast.Module) -> dict[str, Any]:
        self._index_functions(tree)
        self._index_imports(tree)
        self._extract_sites(tree)
        by_short_name: dict[str, list[FunctionInfo]] = {}
        by_qualified_name = {function.qualified_name: function for function in self.functions}
        for function in self.functions:
            by_short_name.setdefault(function.name, []).append(function)

        for function in self.functions:
            self._analyze_function(function)

        # Bounded summary propagation handles wrapper coroutines and tasks that await wrappers.
        summaries_stable = False
        for _ in range(_MAX_SUMMARY_DEPTH):
            changed = False
            for function in self.functions:
                summary = set(function.summary)
                for _, target in function.awaits:
                    callee = self._resolve_function(target, by_short_name, by_qualified_name)
                    if callee is not None:
                        summary.update(callee.summary)
                if summary != function.summary:
                    function.summary = summary
                    changed = True
            if not changed:
                summaries_stable = True
                break
        if not summaries_stable:
            for function in self.functions:
                self._diagnose(
                    function.node, "coroutine cancellation summary depth limit reached"
                )

        for function in self.functions:
            self._propagate_await_findings(function, by_short_name, by_qualified_name)

        self.findings.sort(
            key=lambda item: (
                item["line"],
                item["kind"],
                item["message"],
                json.dumps(item["path"], sort_keys=True),
            )
        )
        self.diagnostics.sort(key=lambda item: (item["line"], item["message"]))
        return {
            "file": self.filename,
            "findings": self.findings,
            "diagnostics": self.diagnostics,
            "async_functions": sorted({function.name for function in self.functions}),
            "cancellation_handlers": sorted(
                self.cancellation_handlers,
                key=lambda item: (item["line"], item["type"]),
            ),
            "task_sites": sorted(self.task_sites, key=lambda item: (item["line"], item["call"])),
            "awaits": sorted(self.await_sites, key=lambda item: (item["line"], item["target"])),
        }

    def _index_functions(self, tree: ast.Module) -> None:
        for node, qualified_name in _qualified_functions(tree):
            self.functions.append(FunctionInfo(node, node.name, qualified_name))

    def _index_imports(self, tree: ast.Module) -> None:
        for node in ast.walk(tree):
            if not isinstance(node, ast.ImportFrom) or node.module not in {
                "asyncio",
                "asyncio.exceptions",
                "asyncio.tasks",
            }:
                continue
            for alias in node.names:
                if alias.name == "CancelledError":
                    self.cancellation_aliases.add(alias.asname or alias.name)
                if alias.name in _TASK_CALLS:
                    self.task_call_names.add(alias.asname or alias.name)
                if alias.name in _SHIELD_CALLS:
                    self.shield_call_names.add(alias.asname or alias.name)

    def _extract_sites(self, tree: ast.Module) -> None:
        for node in ast.walk(tree):
            if isinstance(node, ast.Await):
                self.await_sites.append(
                    {"line": node.lineno, "target": _call_target(node.value) or "unknown"}
                )
            elif isinstance(node, ast.Call):
                call = _name(node.func)
                if call.rsplit(".", 1)[-1] in self.task_call_names:
                    self.task_sites.append(
                        {
                            "line": node.lineno,
                            "call": call,
                            "target": self._task_call_target(node) or "unknown",
                        }
                    )
            elif isinstance(node, ast.ExceptHandler):
                catches, explicit = _handler_catches_cancellation(
                    node, self.cancellation_aliases
                )
                if catches:
                    self.cancellation_handlers.append(
                        {
                            "line": node.lineno,
                            "type": _exception_type_name(node.type),
                            "explicit": explicit,
                        }
                    )

    def _diagnose(self, node: ast.AST, message: str) -> None:
        line = getattr(node, "lineno", 1)
        key = (line, message)
        if key not in self._diagnostic_keys:
            self._diagnostic_keys.add(key)
            self.diagnostics.append(
                {"line": line, "column": getattr(node, "col_offset", 0), "message": message}
            )

    def _finding(
        self,
        node: ast.AST,
        kind: str,
        message: str,
        confidence: str,
        evidence: Iterable[dict[str, Any]],
    ) -> dict[str, Any]:
        path = list(evidence)[-_MAX_PATH:]
        finding = {
            "line": getattr(node, "lineno", 1),
            "column": getattr(node, "col_offset", 0),
            "kind": kind,
            "message": message,
            "confidence": confidence,
            "path": path,
        }
        return finding

    def _record_finding(
        self,
        function: FunctionInfo,
        node: ast.AST,
        kind: str,
        message: str,
        confidence: str,
        evidence: Iterable[dict[str, Any]],
    ) -> None:
        finding = self._finding(node, kind, message, confidence, evidence)
        function.summary.add(kind)
        self.findings.append(finding)

    def _analyze_function(self, function: FunctionInfo) -> None:
        nodes = list(_scope_nodes(function.node))
        function.task_targets = self._task_bindings(nodes)

        for node in nodes:
            if isinstance(node, ast.Match):
                self._diagnose(node, "match control flow is not modeled")
            elif hasattr(ast, "TryStar") and isinstance(node, ast.TryStar):
                self._diagnose(node, "except* cancellation handling is not modeled")
            elif isinstance(node, (ast.For, ast.AsyncFor, ast.While)):
                self._diagnose(node, "loop control flow is not modeled")
            elif isinstance(node, (ast.With, ast.AsyncWith)):
                self._diagnose(node, "context-manager exception suppression is not modeled")
            elif isinstance(node, ast.comprehension) and node.is_async:
                self._diagnose(node, "asynchronous comprehension control flow is not modeled")

            if isinstance(node, ast.Await):
                target = self._await_target(
                    node.value, function.task_targets, self.task_call_names
                )
                function.awaits.append((node, target))

            if isinstance(node, ast.Try):
                self._analyze_try(function, node)

            if isinstance(node, ast.Await) and isinstance(node.value, ast.Call):
                call_name = _name(node.value.func).rsplit(".", 1)[-1]
                if call_name in self.shield_call_names:
                    self._record_finding(
                        function,
                        node,
                        "deferred",
                        "shield-like await can delay cancellation delivery",
                        "medium",
                        (_loc(node, "shield", f"await {_name(node.value.func)}"),),
                    )

    def _task_bindings(self, nodes: list[ast.AST]) -> dict[str, str]:
        targets: dict[str, str] = {}
        for node in nodes:
            if isinstance(node, ast.Assign):
                target = self._assigned_target(node.value)
                target = targets.get(target, target)
                for assigned in node.targets:
                    if isinstance(assigned, ast.Name) and target:
                        targets[assigned.id] = target
            elif isinstance(node, ast.AnnAssign) and node.value is not None:
                target = self._assigned_target(node.value)
                target = targets.get(target, target)
                if isinstance(node.target, ast.Name) and target:
                    targets[node.target.id] = target
        return targets

    def _assigned_target(self, value: ast.AST) -> str:
        is_task_creation = (
            isinstance(value, ast.Call)
            and _name(value.func).rsplit(".", 1)[-1] in self.task_call_names
        )
        if is_task_creation:
            return self._task_call_target(value)
        return _call_target(value)

    @staticmethod
    def _task_call_target(node: ast.Call) -> str:
        if not node.args:
            return ""
        argument = node.args[0]
        return _name(argument.func) if isinstance(argument, ast.Call) else _name(argument)

    @staticmethod
    def _await_target(
        value: ast.AST, task_targets: dict[str, str], task_call_names: set[str]
    ) -> str | None:
        if isinstance(value, ast.Call):
            short = _name(value.func).rsplit(".", 1)[-1]
            if short in task_call_names:
                target = Analyzer._task_call_target(value)
                return task_targets.get(target, target) or None
            target = _name(value.func)
            return task_targets.get(target, target) or None
        target = _name(value)
        return task_targets.get(target, target) or None

    @staticmethod
    def _resolve_function(
        target: str | None,
        by_short_name: dict[str, list[FunctionInfo]],
        by_qualified_name: dict[str, FunctionInfo],
    ) -> FunctionInfo | None:
        if not target:
            return None
        if target in by_qualified_name:
            return by_qualified_name[target]
        matches = by_short_name.get(target.rsplit(".", 1)[-1], [])
        return matches[0] if len(matches) == 1 else None

    def _analyze_try(self, function: FunctionInfo, statement: ast.Try) -> None:
        protected_awaits = [
            node
            for node in _scope_nodes(ast.Module(body=statement.body, type_ignores=[]))
            if isinstance(node, ast.Await)
        ]
        for handler in statement.handlers:
            catches, explicit = _handler_catches_cancellation(
                handler, self.cancellation_aliases
            )
            if not catches:
                continue
            caught_name = handler.name
            caught_detail = _exception_type_name(handler.type)
            initial = (_loc(handler, "caught", caught_detail),)
            outcomes = self._handler_outcomes(handler.body, initial, caught_name)
            branchy = any(
                isinstance(node, (ast.If, ast.Match))
                for node in _scope_nodes(ast.Module(body=handler.body, type_ignores=[]))
            )
            for outcome, endpoint, evidence in outcomes:
                if outcome == "swallowed":
                    confidence = "high" if explicit and not branchy else "medium"
                    self._record_finding(
                        function,
                        handler,
                        "swallowed",
                        "cancellation is caught without a visible re-raise",
                        confidence,
                        evidence,
                    )
                elif outcome == "converted":
                    self._record_finding(
                        function,
                        endpoint,
                        "converted",
                        "cancellation handler raises an unrelated exception",
                        "high" if explicit else "medium",
                        evidence,
                    )
                elif outcome == "propagated" and any(item["kind"] == "cleanup-await" for item in evidence):
                    self._record_finding(
                        function,
                        endpoint,
                        "deferred",
                        "cancellation is re-raised after awaited cleanup",
                        "medium",
                        evidence,
                    )

        if statement.finalbody and protected_awaits:
            cleanup_awaits = [
                node
                for node in _scope_nodes(ast.Module(body=statement.finalbody, type_ignores=[]))
                if isinstance(node, ast.Await)
            ]
            if cleanup_awaits:
                protected = protected_awaits[0]
                cleanup = cleanup_awaits[0]
                self._record_finding(
                    function,
                    cleanup,
                    "deferred",
                    "finally awaits cleanup before pending cancellation can propagate",
                    "medium",
                    (
                        _loc(
                            protected,
                            "await",
                            f"await {_call_target(protected.value) or 'operation'}",
                        ),
                        _loc(statement, "finally", "cleanup runs while cancellation unwinds"),
                        _loc(
                            cleanup,
                            "cleanup-await",
                            f"await {_call_target(cleanup.value) or 'cleanup'}",
                        ),
                    ),
                )

            overriding = self._finally_overrides(statement.finalbody)
            for kind, endpoint, detail in overriding:
                evidence = (
                    _loc(
                        protected_awaits[0],
                        "await",
                        f"await {_call_target(protected_awaits[0].value) or 'operation'}",
                    ),
                    _loc(statement, "finally", "finally block overrides pending cancellation"),
                    _loc(endpoint, kind, detail),
                )
                finding_kind = "swallowed" if kind == "return" else "converted"
                description = (
                    "finally return suppresses pending cancellation"
                    if finding_kind == "swallowed"
                    else "finally raises an unrelated exception during cancellation"
                )
                self._record_finding(
                    function, endpoint, finding_kind, description, "medium", evidence
                )

    def _handler_outcomes(
        self,
        statements: list[ast.stmt],
        initial: tuple[dict[str, Any], ...],
        handler_name: str | None,
        terminal_fallthrough: bool = True,
    ) -> list[tuple[str, ast.AST, tuple[dict[str, Any], ...]]]:
        active: list[tuple[dict[str, Any], ...]] = [initial]
        completed: list[tuple[str, ast.AST, tuple[dict[str, Any], ...]]] = []

        for statement in statements:
            next_active: list[tuple[dict[str, Any], ...]] = []
            for evidence in active:
                if isinstance(statement, ast.Raise):
                    if _raised_cancellation(
                        statement, handler_name, self.cancellation_aliases
                    ):
                        completed.append(
                            (
                                "propagated",
                                statement,
                                evidence + (_loc(statement, "reraised", "cancellation propagates"),),
                            )
                        )
                    else:
                        completed.append(
                            (
                                "converted",
                                statement,
                                evidence + (_loc(statement, "raise", "raises another exception"),),
                            )
                        )
                elif isinstance(statement, ast.Return):
                    completed.append(
                        (
                            "swallowed",
                            statement,
                            evidence
                            + (_loc(statement, "return", "handler exits without re-raising"),),
                        )
                    )
                elif isinstance(statement, ast.If):
                    condition = _loc(statement, "branch", "handler path depends on a condition")
                    for branch in (statement.body, statement.orelse):
                        branch_outcomes = self._handler_outcomes(
                            branch,
                            evidence + (condition,),
                            handler_name,
                            terminal_fallthrough=False,
                        )
                        for outcome, endpoint, branch_evidence in branch_outcomes:
                            if outcome == "fallthrough":
                                next_active.append(branch_evidence)
                            else:
                                completed.append((outcome, endpoint, branch_evidence))
                elif isinstance(statement, (ast.With, ast.AsyncWith)):
                    nested = self._handler_outcomes(
                        statement.body,
                        evidence,
                        handler_name,
                        terminal_fallthrough=False,
                    )
                    for outcome, endpoint, nested_evidence in nested:
                        if outcome == "fallthrough":
                            next_active.append(nested_evidence)
                        else:
                            completed.append((outcome, endpoint, nested_evidence))
                else:
                    awaited = [node for node in _scope_nodes(statement) if isinstance(node, ast.Await)]
                    next_evidence = evidence
                    for node in awaited:
                        next_evidence += (
                            _loc(
                                node,
                                "cleanup-await",
                                f"await {_call_target(node.value) or 'cleanup'}",
                            ),
                        )
                    next_active.append(next_evidence)

            if len(completed) + len(next_active) > _MAX_HANDLER_PATHS:
                self._diagnose(statement, "cancellation handler path limit reached")
                completed = completed[:_MAX_HANDLER_PATHS]
                remaining = _MAX_HANDLER_PATHS - len(completed)
                next_active = next_active[:remaining]

            active = next_active
            if not active:
                break

        for evidence in active:
            endpoint: ast.AST = statements[-1] if statements else ast.Pass(lineno=1, col_offset=0)
            outcome = "swallowed" if terminal_fallthrough else "fallthrough"
            completed.append(
                (
                    outcome,
                    endpoint,
                    evidence + (_loc(endpoint, "fallthrough", "handler completes without re-raising"),),
                )
            )
        return completed

    def _finally_overrides(self, statements: list[ast.stmt]) -> list[tuple[str, ast.AST, str]]:
        outcomes: list[tuple[str, ast.AST, str]] = []
        for node in _scope_nodes(ast.Module(body=statements, type_ignores=[])):
            if isinstance(node, ast.Return):
                outcomes.append(("return", node, "return overrides the active exception"))
            elif isinstance(node, ast.Raise) and not _raised_cancellation(
                node, None, self.cancellation_aliases
            ):
                outcomes.append(("raise", node, "raise replaces the active exception"))
        return outcomes

    def _propagate_await_findings(
        self,
        function: FunctionInfo,
        by_short_name: dict[str, list[FunctionInfo]],
        by_qualified_name: dict[str, FunctionInfo],
    ) -> None:
        reported: set[tuple[int, str, str]] = set()
        for node, target in function.awaits:
            callee = self._resolve_function(target, by_short_name, by_qualified_name)
            if callee is None:
                continue
            for kind in sorted(callee.summary):
                key = (node.lineno, kind, callee.qualified_name)
                if key in reported:
                    continue
                reported.add(key)
                descriptions = {
                    "swallowed": "awaited coroutine or task may consume cancellation",
                    "deferred": "awaited coroutine or task may defer cancellation during cleanup",
                    "converted": "awaited coroutine or task may convert cancellation into another failure",
                }
                evidence = (
                    _loc(node, "await", f"awaits local coroutine or task {target}"),
                    _loc(callee.node, "callee-risk", f"{callee.qualified_name} has {kind} cancellation path"),
                )
                finding = self._finding(node, kind, descriptions[kind], "medium", evidence)
                self.findings.append(finding)


def analyze_source(source: str, filename: str = "<string>") -> dict[str, Any]:
    try:
        tree = ast.parse(source, filename=filename)
    except SyntaxError as exc:
        return {
            "file": filename,
            "findings": [],
            "diagnostics": [
                {
                    "line": exc.lineno or 1,
                    "column": exc.offset or 0,
                    "message": f"syntax error: {exc.msg}",
                }
            ],
            "async_functions": [],
            "cancellation_handlers": [],
            "task_sites": [],
            "awaits": [],
        }
    return Analyzer(filename).run(tree)


def scan_paths(paths: list[str | Path]) -> dict[str, Any]:
    files: list[Path] = []
    diagnostics: list[dict[str, Any]] = []
    for value in paths:
        path = Path(value)
        if path.is_dir():
            files.extend(sorted(path.rglob("*.py")))
        elif path.is_file() and path.suffix == ".py":
            files.append(path)
        elif not path.exists():
            diagnostics.append(
                {"file": str(path), "line": 1, "column": 0, "message": "input path does not exist"}
            )
        else:
            diagnostics.append(
                {
                    "file": str(path),
                    "line": 1,
                    "column": 0,
                    "message": "unsupported input: expected a Python file or directory",
                }
            )

    unique = sorted({path.resolve() for path in files})
    results = []
    for path in unique:
        try:
            source = path.read_text(encoding="utf-8")
        except (OSError, UnicodeError) as exc:
            diagnostics.append(
                {
                    "file": str(path),
                    "line": 1,
                    "column": 0,
                    "message": f"could not read input: {exc}",
                }
            )
        else:
            results.append(analyze_source(source, str(path)))
    for result in results:
        diagnostics.extend({"file": result["file"], **item} for item in result["diagnostics"])
    findings = [
        {"file": result["file"], **finding}
        for result in results
        for finding in result["findings"]
    ]
    findings.sort(key=lambda item: (item["file"], item["line"], item["kind"], item["message"]))
    diagnostics.sort(key=lambda item: (item["file"], item["line"], item["message"]))
    return {"results": results, "findings": findings, "diagnostics": diagnostics}
