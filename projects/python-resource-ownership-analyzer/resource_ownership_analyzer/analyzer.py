"""Bounded, path-sensitive analysis of common Python resource lifetimes."""

from __future__ import annotations

import ast
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

VERSION = 1


@dataclass(frozen=True)
class Summary:
    """Effects of a call, matched by qualified or short function name."""

    acquire: bool = False
    release_arg: int | None = None
    transfer_arg: int | None = None
    returns_resource: bool = False


DEFAULT_SUMMARIES: dict[str, Summary] = {
    "open": Summary(returns_resource=True),
    "Path.open": Summary(returns_resource=True),
    "threading.Lock": Summary(returns_resource=True),
    "threading.RLock": Summary(returns_resource=True),
    "asyncio.Lock": Summary(returns_resource=True),
    "Lock": Summary(returns_resource=True),
    "RLock": Summary(returns_resource=True),
    "acquire": Summary(acquire=True),
    "release": Summary(release_arg=0),
    "close": Summary(release_arg=0),
    "unlock": Summary(release_arg=0),
}


@dataclass(frozen=True, order=True)
class Location:
    path: str
    line: int
    column: int

    def as_dict(self) -> dict[str, Any]:
        return {"path": self.path, "line": self.line, "column": self.column}


@dataclass(frozen=True)
class Resource:
    identity: str
    acquired: Location
    kind: str


@dataclass
class State:
    aliases: dict[str, str] = field(default_factory=dict)
    live: dict[str, Resource] = field(default_factory=dict)
    escaped: set[str] = field(default_factory=set)

    def clone(self) -> State:
        return State(dict(self.aliases), dict(self.live), set(self.escaped))

    def signature(self) -> tuple[Any, ...]:
        return (tuple(sorted(self.aliases.items())), tuple(sorted(self.live)), tuple(sorted(self.escaped)))


@dataclass
class Outcome:
    state: State
    terminal: str | None = None
    location: Location | None = None
    trace: tuple[str, ...] = ()


class Analyzer:
    def __init__(self, *, max_files: int = 500, max_bytes: int = 2_000_000,
                 max_paths: int = 128, max_loop_iterations: int = 2,
                 summaries: dict[str, Summary | dict[str, Any]] | None = None,
                 exclusions: tuple[str, ...] = ()) -> None:
        if min(max_files, max_bytes, max_paths, max_loop_iterations) < 1:
            raise ValueError("analysis limits must be positive")
        self.max_files, self.max_bytes = max_files, max_bytes
        self.max_paths, self.max_loop_iterations = max_paths, max_loop_iterations
        self.exclusions = exclusions
        self.summaries = dict(DEFAULT_SUMMARIES)
        for name, value in (summaries or {}).items():
            self.summaries[name] = value if isinstance(value, Summary) else Summary(**value)
        self.diagnostics: dict[tuple[Any, ...], dict[str, Any]] = {}
        self.truncations: list[dict[str, Any]] = []
        self.cfgs: list[dict[str, Any]] = []
        self.current_path = ""

    def run(self, paths: list[str | Path]) -> dict[str, Any]:
        files = self._discover(paths)
        for path in files:
            self.current_path = str(path)
            if path.stat().st_size > self.max_bytes:
                self.truncations.append({"kind": "file_too_large", "path": str(path),
                                         "limit": self.max_bytes})
                continue
            try:
                tree = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
            except (OSError, UnicodeError, SyntaxError) as exc:
                self.truncations.append({"kind": "parse_error", "path": str(path),
                                         "detail": str(exc)})
                continue
            for node in ast.walk(tree):
                if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    self._analyze_function(node)
        return {"version": VERSION, "files": len(files), "diagnostics": sorted(
            self.diagnostics.values(), key=lambda item: (item["location"]["path"],
            item["location"]["line"], item["kind"], item["resource"])),
            "truncations": sorted(self.truncations, key=lambda item: (item["path"], item["kind"])),
            "cfgs": sorted(self.cfgs, key=lambda item: (item["path"], item["function"]))}

    def _discover(self, paths: list[str | Path]) -> list[Path]:
        found: set[Path] = set()
        for raw in paths:
            path = Path(raw)
            candidates = [path] if path.is_file() else sorted(path.rglob("*.py")) if path.is_dir() else []
            found.update(candidate.resolve() for candidate in candidates if candidate.suffix == ".py"
                         and not any(exclusion in str(candidate) for exclusion in self.exclusions))
            if len(found) > self.max_files:
                raise ValueError(f"discovery exceeds max_files={self.max_files}")
        return sorted(found)

    def _analyze_function(self, node: ast.FunctionDef | ast.AsyncFunctionDef) -> None:
        name = node.name
        self.current_function = name
        initial = State()
        parameters = [arg.arg for arg in node.args.posonlyargs + node.args.args + node.args.kwonlyargs]
        for parameter in parameters:
            identity = f"param:{parameter}"
            initial.aliases[parameter] = identity
            initial.live[identity] = Resource(identity, self._loc(node), "parameter")
        outcomes = self._block(node.body, [Outcome(initial)])
        for outcome in outcomes:
            if outcome.terminal is None:
                outcome.terminal = "fallthrough"
                outcome.location = self._loc(node)
        graph_nodes = sorted({(type(stmt).__name__, stmt.lineno) for stmt in ast.walk(node)
                              if isinstance(stmt, ast.stmt)})
        self.cfgs.append({"path": self.current_path, "function": name,
                          "nodes": [{"kind": kind, "line": line} for kind, line in graph_nodes]})
        for outcome in outcomes:
            if outcome.terminal in ("return", "raise", "fallthrough"):
                self._report_leaks(outcome, outcome.terminal)

    def _block(self, statements: list[ast.stmt], outcomes: list[Outcome]) -> list[Outcome]:
        current = outcomes
        for stmt in statements:
            continuing = [outcome for outcome in current if outcome.terminal is None]
            stopped = [outcome for outcome in current if outcome.terminal is not None]
            current = stopped + [result for outcome in continuing for result in self._statement(stmt, outcome)]
            current = self._bound(current, stmt)
        return current

    def _statement(self, stmt: ast.stmt, outcome: Outcome) -> list[Outcome]:
        state = outcome.state.clone()
        trace = outcome.trace + (f"line {stmt.lineno}: {type(stmt).__name__}",)
        if isinstance(stmt, ast.If):
            return (self._block(stmt.body, [Outcome(state.clone(), trace=trace)]) +
                    self._block(stmt.orelse, [Outcome(state.clone(), trace=trace)]))
        if isinstance(stmt, (ast.For, ast.AsyncFor, ast.While)):
            skipped = Outcome(state.clone(), trace=trace + ("loop may execute zero times",))
            iterations = [Outcome(state.clone(), trace=trace)]
            for _ in range(self.max_loop_iterations):
                iterations = self._block(stmt.body, iterations)
            results = [skipped] + iterations
            if self.max_loop_iterations > 1:
                self._truncate("loop_iterations", stmt, self.max_loop_iterations)
            return results
        if isinstance(stmt, ast.Try):
            body = self._block(stmt.body, [Outcome(state.clone(), trace=trace)])
            handlers = [result for handler in stmt.handlers for result in self._block(
                handler.body, [Outcome(state.clone(), trace=trace + ("exception handler",))])]
            # Calls can raise between any two statements. Handler-entry state is a conservative
            # snapshot and cleanup in finally is applied to every normal and exceptional path.
            results = self._block(stmt.orelse, [item for item in body if item.terminal is None])
            results += [item for item in body if item.terminal is not None] + handlers
            if stmt.finalbody:
                terminals = [(item.terminal, item.location) for item in results]
                for item in results:
                    item.terminal = None
                finalized = self._block(stmt.finalbody, results)
                for item, (terminal, location) in zip(finalized, terminals):
                    if item.terminal is None:
                        item.terminal, item.location = terminal, location
                results = finalized
            return results
        if isinstance(stmt, (ast.With, ast.AsyncWith)):
            for item in stmt.items:
                resource = self._acquire(state, item.context_expr, "context-managed")
                if item.optional_vars:
                    self._assign(item.optional_vars, resource, state)
            results = self._block(stmt.body, [Outcome(state, trace=trace + ("context manager cleanup",))])
            for result in results:
                for item in stmt.items:
                    identity = self._resolve(item.optional_vars, result.state) if item.optional_vars else None
                    if identity:
                        result.state.live.pop(identity, None)
            return results
        if isinstance(stmt, ast.Return):
            value = self._value(stmt.value, state)
            if value and value in state.live:
                resource = state.live[value]
                state.escaped.add(value)
                state.live.pop(value, None)
                self._report("ownership_escape", resource, stmt,
                    "resource ownership escapes through return", trace)
            return [Outcome(state, "return", self._loc(stmt), trace)]
        if isinstance(stmt, ast.Raise):
            return [Outcome(state, "raise", self._loc(stmt), trace)]
        if isinstance(stmt, ast.Assign):
            value = self._value(stmt.value, state)
            for target in stmt.targets:
                self._assign(target, value, state)
            return [Outcome(state, trace=trace)]
        if isinstance(stmt, ast.AnnAssign):
            value = self._value(stmt.value, state)
            self._assign(stmt.target, value, state)
            return [Outcome(state, trace=trace)]
        if isinstance(stmt, ast.Expr):
            self._value(stmt.value, state)
            # An unhandled exception may leave at this exact operation.
            if isinstance(stmt.value, ast.Call):
                return [Outcome(state.clone(), "raise", self._loc(stmt.value),
                                trace + ("call may raise",)),
                        Outcome(state, trace=trace)]
            return [Outcome(state, trace=trace)]
        if isinstance(stmt, (ast.Break, ast.Continue)):
            return [Outcome(state, "break" if isinstance(stmt, ast.Break) else "continue",
                            self._loc(stmt), trace)]
        if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.Pass)):
            return [Outcome(state, trace=trace)]
        for child in ast.walk(stmt):
            if isinstance(child, ast.Call):
                self._value(child, state)
        return [Outcome(state, trace=trace)]

    def _value(self, node: ast.expr | None, state: State) -> str | None:
        if node is None:
            return None
        if isinstance(node, ast.Name):
            return state.aliases.get(node.id)
        if isinstance(node, ast.Call):
            name = self._call_name(node.func)
            summary = self.summaries.get(name) or self.summaries.get(name.rsplit(".", 1)[-1])
            if summary:
                if summary.acquire or summary.returns_resource:
                    resource = self._acquire(state, node, name.rsplit(".", 1)[-1])
                    return resource
                if summary.release_arg is not None:
                    target = self._argument_resource(node, summary.release_arg, state)
                    if target:
                        self._release(target, node, state)
                    elif isinstance(node.func, ast.Attribute):
                        target = self._resolve(node.func.value, state)
                        if target:
                            self._release(target, node, state)
                if summary.transfer_arg is not None:
                    target = self._argument_resource(node, summary.transfer_arg, state)
                    if target:
                        state.escaped.add(target)
                        state.live.pop(target, None)
                return None
            for arg in node.args:
                identity = self._value(arg, state)
                if identity and identity in state.live:
                    resource = state.live[identity]
                    self._report("ownership_escape", resource, node,
                                 f"ownership passed to unsummarized call {name or '<dynamic>'}",
                                 (f"acquired at {resource.acquired.path}:{resource.acquired.line}",
                                  f"passed at line {node.lineno}"))
                    state.escaped.add(identity)
                    state.live.pop(identity, None)
            return None
        if isinstance(node, ast.Await):
            return self._value(node.value, state)
        return None

    def _acquire(self, state: State, node: ast.AST, kind: str) -> str:
        loc = self._loc(node)
        identity = f"{loc.path}:{loc.line}:{loc.column}"
        previous = state.aliases.get("<temporary>")
        if previous and previous in state.live:
            self._report("leak", state.live[previous], node, "temporary overwritten before release",
                         ("resource acquired", f"reassigned at line {loc.line}"))
        state.live[identity] = Resource(identity, loc, kind)
        state.aliases["<temporary>"] = identity
        return identity

    def _assign(self, target: ast.expr, identity: str | None, state: State) -> None:
        if isinstance(target, ast.Name):
            previous = state.aliases.get(target.id)
            if previous and previous != identity and previous in state.live:
                self._report("leak", state.live[previous], target, f"{target.id} overwritten before release",
                             (f"acquired at line {state.live[previous].acquired.line}",
                              f"reassigned at line {target.lineno}"))
            if identity:
                state.aliases[target.id] = identity
            else:
                state.aliases.pop(target.id, None)

    def _release(self, identity: str, node: ast.AST, state: State) -> None:
        if identity not in state.live:
            self._report_raw("double_release", identity, self._loc(node), "release after ownership ended",
                             (f"release at line {self._loc(node).line}",))
            return
        del state.live[identity]

    def _report_leaks(self, outcome: Outcome, exit_kind: str) -> None:
        for identity, resource in outcome.state.live.items():
            if identity in outcome.state.escaped or resource.kind == "parameter":
                continue
            self._report("leak", resource, outcome.location or resource.acquired,
                         f"resource remains live on {exit_kind}",
                         outcome.trace + (f"{exit_kind} at line {outcome.location.line if outcome.location else '?'}",))

    def _report(self, kind: str, resource: Resource, node: ast.AST | Location, message: str,
                trace: tuple[str, ...]) -> None:
        location = node if isinstance(node, Location) else self._loc(node)
        self._report_raw(kind, resource.identity, location, message,
                         (f"acquired at {resource.acquired.path}:{resource.acquired.line}",) + trace)

    def _report_raw(self, kind: str, identity: str, location: Location, message: str,
                    trace: tuple[str, ...]) -> None:
        key = (kind, identity, location.path, location.line, message)
        record = {"kind": kind, "resource": identity, "location": location.as_dict(),
                  "message": message, "trace": list(trace)}
        previous = self.diagnostics.get(key)
        if previous is None or tuple(record["trace"]) < tuple(previous["trace"]):
            self.diagnostics[key] = record

    def _bound(self, outcomes: list[Outcome], node: ast.AST) -> list[Outcome]:
        unique: dict[tuple[Any, ...], Outcome] = {}
        for outcome in outcomes:
            key = (outcome.state.signature(), outcome.terminal)
            unique.setdefault(key, outcome)
        results = list(unique.values())
        if len(results) > self.max_paths:
            results = results[:self.max_paths]
            self._truncate("path_states", node, self.max_paths)
        return results

    def _truncate(self, kind: str, node: ast.AST, limit: int) -> None:
        item = {"kind": kind, "path": self.current_path, "function": self.current_function,
                "line": getattr(node, "lineno", 0), "limit": limit}
        if item not in self.truncations:
            self.truncations.append(item)

    def _resolve(self, node: ast.expr | None, state: State) -> str | None:
        return state.aliases.get(node.id) if isinstance(node, ast.Name) else None

    def _argument_resource(self, call: ast.Call, index: int, state: State) -> str | None:
        if index < len(call.args):
            return self._resolve(call.args[index], state)
        return None

    def _call_name(self, node: ast.expr) -> str:
        if isinstance(node, ast.Name):
            return node.id
        if isinstance(node, ast.Attribute):
            prefix = self._call_name(node.value)
            return f"{prefix}.{node.attr}" if prefix else node.attr
        return ""

    def _loc(self, node: ast.AST) -> Location:
        return Location(self.current_path, getattr(node, "lineno", 0), getattr(node, "col_offset", 0))


def analyze_paths(paths: list[str | Path], **options: Any) -> dict[str, Any]:
    return Analyzer(**options).run(paths)
