"""AST-based, conservative task lifetime analysis.

The CFG is intentionally intraprocedural. Task aliases are tracked by name; joins
operate over a finite lattice and loops converge by worklist iteration.
"""
from __future__ import annotations

import ast
from collections import deque
from dataclasses import dataclass
from typing import Any


@dataclass(frozen=True, order=True)
class Span:
    line: int
    column: int
    end_line: int
    end_column: int

    @classmethod
    def of(cls, node: ast.AST) -> "Span":
        return cls(getattr(node, "lineno", 1), getattr(node, "col_offset", 0) + 1,
                   getattr(node, "end_lineno", getattr(node, "lineno", 1)),
                   getattr(node, "end_col_offset", 0) + 1)


@dataclass(frozen=True)
class Finding:
    code: str
    severity: str
    message: str
    function: str
    span: Span

    def to_dict(self) -> dict[str, Any]:
        return {"code": self.code, "severity": self.severity, "message": self.message,
                "function": self.function,
                "span": {"line": self.span.line, "column": self.span.column,
                         "end_line": self.span.end_line, "end_column": self.span.end_column}}


@dataclass(frozen=True)
class Analysis:
    findings: tuple[Finding, ...]
    functions: tuple[dict[str, Any], ...]


@dataclass
class Block:
    index: int
    nodes: list[ast.stmt]
    successors: set[int]


def _call_name(node: ast.AST) -> str:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        base = _call_name(node.value)
        return f"{base}.{node.attr}" if base else node.attr
    return ""


def _task_creation(node: ast.AST) -> str | None:
    if not isinstance(node, ast.Call):
        return None
    name = _call_name(node.func)
    if name in {"asyncio.create_task", "asyncio.ensure_future", "create_task", "ensure_future",
                "TaskGroup.create_task"} or name.endswith(".create_task"):
        return "task"
    if isinstance(node.func, ast.Attribute) and node.func.attr in {"gather", "wait"}:
        return "managed"
    return None


def _expr_coroutines(expr: ast.AST) -> list[ast.Call]:
    """Find bare async calls that are not consumed by await/task APIs."""
    found: list[ast.Call] = []
    def visit(n: ast.AST, consumed: bool = False) -> None:
        if isinstance(n, ast.Await):
            visit(n.value, True)
            return
        if isinstance(n, ast.Call):
            kind = _task_creation(n)
            if kind:
                if kind == "task":
                    for arg in n.args:
                        visit(arg, True)
                else:
                    for arg in n.args:
                        visit(arg, True)
                return
            # A call used as a coroutine argument is considered transferred to the
            # enclosing call only for known scheduling/join APIs above.
            if not consumed and _looks_async_call(n):
                found.append(n)
            for child in ast.iter_child_nodes(n):
                visit(child, False)
            return
        for child in ast.iter_child_nodes(n):
            visit(child, consumed)
    visit(expr)
    return found


def _looks_async_call(call: ast.Call) -> bool:
    # The enclosing function's local async definitions are resolved later by caller.
    return False


class _CFGBuilder:
    def __init__(self, body: list[ast.stmt]):
        self.blocks: dict[int, Block] = {}
        self.next_id = 0
        self.entry = self._block([])
        exits = self._sequence(body, {self.entry})
        self.exits = exits

    def _block(self, nodes: list[ast.stmt]) -> int:
        idx = self.next_id
        self.next_id += 1
        self.blocks[idx] = Block(idx, nodes, set())
        return idx

    def _sequence(self, statements: list[ast.stmt], incoming: set[int]) -> set[int]:
        current = incoming
        for stmt in statements:
            if not current:
                break
            if isinstance(stmt, ast.If):
                branch = self._block([stmt.test])
                for prev in current:
                    self.blocks[prev].successors.add(branch)
                left = self._sequence(stmt.body, {branch})
                right = self._sequence(stmt.orelse, {branch}) if stmt.orelse else {branch}
                current = left | right
                continue
            if isinstance(stmt, (ast.For, ast.AsyncFor, ast.While)):
                test = self._block([stmt.iter if isinstance(stmt, (ast.For, ast.AsyncFor)) else stmt.test])
                for prev in current:
                    self.blocks[prev].successors.add(test)
                body_exits = self._sequence(stmt.body, {test})
                for e in body_exits:
                    self.blocks[e].successors.add(test)
                after = self._block([])
                self.blocks[test].successors.add(after)
                current = self._sequence(stmt.orelse, {after}) if stmt.orelse else {after}
                continue
            if isinstance(stmt, (ast.With, ast.AsyncWith)):
                # Scope itself is retained as one statement; its body has normal CFG.
                enter = self._block([stmt])
                for prev in current:
                    self.blocks[prev].successors.add(enter)
                current = self._sequence(stmt.body, {enter})
                continue
            block = self._block([stmt])
            for prev in current:
                self.blocks[prev].successors.add(block)
            if isinstance(stmt, (ast.Return, ast.Raise, ast.Break, ast.Continue)):
                current = set()
            else:
                current = {block}
        return current


UNKNOWN = "?"


def _join_state(old: dict[str, frozenset[str]] | None,
                new: dict[str, frozenset[str]]) -> dict[str, frozenset[str]]:
    if old is None:
        return dict(new)
    merged: dict[str, frozenset[str]] = {}
    for name in old.keys() | new.keys():
        a, b = old.get(name, frozenset({UNKNOWN})), new.get(name, frozenset({UNKNOWN}))
        merged[name] = a | b
    return merged


def _names(node: ast.AST) -> set[str]:
    return {n.id for n in ast.walk(node) if isinstance(n, ast.Name)}


def _analyze_function(fn: ast.AsyncFunctionDef, async_names: set[str]) -> tuple[list[Finding], dict[str, Any]]:
    cfg = _CFGBuilder(fn.body)
    creations: dict[int, tuple[str, Span]] = {}
    awaits: dict[int, set[str]] = {}
    cancels: dict[int, set[str]] = {}
    assignments: dict[int, tuple[str, str | None]] = {}
    bare: list[Finding] = []
    task_serial = 0
    # Identify direct await expressions, assignments and coroutine drops.
    for block in cfg.blocks.values():
        for stmt in block.nodes:
            if isinstance(stmt, ast.Expr):
                scheduled_calls: set[int] = set()
                for candidate in ast.walk(stmt.value):
                    if isinstance(candidate, ast.Call) and _task_creation(candidate) == "task":
                        scheduled_calls.update(id(child) for arg in candidate.args for child in ast.walk(arg))
                for n in ast.walk(stmt.value):
                    if isinstance(n, ast.Await):
                        awaits.setdefault(block.index, set()).update(_names(n.value))
                    if isinstance(n, ast.Call) and isinstance(n.func, ast.Attribute) and n.func.attr == "cancel":
                        cancels.setdefault(block.index, set()).update(_names(n.func.value))
                for n in ast.walk(stmt.value):
                    if (isinstance(n, ast.Call) and isinstance(n.func, ast.Name) and
                            n.func.id in async_names and id(n) not in scheduled_calls):
                        if not any(n is a.value for a in ast.walk(stmt.value) if isinstance(a, ast.Await)):
                            bare.append(Finding("unawaited-coroutine", "warning",
                                f"Coroutine {n.func.id}() is called without being awaited or scheduled.",
                                fn.name, Span.of(n)))
            if isinstance(stmt, ast.Assign) and len(stmt.targets) == 1 and isinstance(stmt.targets[0], ast.Name):
                target = stmt.targets[0].id
                value = stmt.value
                if _task_creation(value) == "task":
                    task_serial += 1
                    token = f"task:{fn.name}:{task_serial}"
                    creations[block.index] = (token, Span.of(value))
                    assignments[block.index] = (target, token)
                elif isinstance(value, ast.Name):
                    assignments[block.index] = (target, value.id)
                else:
                    assignments[block.index] = (target, None)
            if isinstance(stmt, ast.Expr) and isinstance(stmt.value, ast.Call):
                call = stmt.value
                if _task_creation(call) == "task":
                    task_serial += 1
                    creations[block.index] = (f"task:{fn.name}:{task_serial}", Span.of(call))
    # Include task creation nested in direct assignment (already above), and managed TaskGroup.
    in_states: dict[int, dict[str, frozenset[str]]] = {cfg.entry: {}}
    out_states: dict[int, dict[str, frozenset[str]]] = {}
    queue = deque([cfg.entry])
    while queue:
        idx = queue.popleft()
        state = dict(in_states[idx])
        if idx in creations:
            token, _ = creations[idx]
            # Expression creation is unbound; assignment is associated below.
            target = next((t for b, (t, _) in assignments.items() if b == idx), None)
            if target:
                state[target] = frozenset({token})
            else:
                state[f"<dropped:{token}>"] = frozenset({token})
        if idx in assignments and idx not in creations:
            target, source = assignments[idx]
            state[target] = state.get(source, frozenset({UNKNOWN})) if source else frozenset({UNKNOWN})
        for name in awaits.get(idx, set()):
            if name in state:
                state[name] = state[name] | {"done"}
        for name in cancels.get(idx, set()):
            if name in state:
                state[name] = state[name] | {"cancelled"}
        previous = out_states.get(idx)
        if previous == state:
            continue
        out_states[idx] = state
        for nxt in cfg.blocks[idx].successors:
            merged = _join_state(in_states.get(nxt), state)
            if in_states.get(nxt) != merged:
                in_states[nxt] = merged
                queue.append(nxt)
    findings = list(bare)
    task_info: list[dict[str, Any]] = []
    reported: set[tuple[str, int]] = set()
    taskgroup_ranges: list[tuple[int, int]] = []
    for node in ast.walk(fn):
        if isinstance(node, (ast.With, ast.AsyncWith)) and any(
                isinstance(item.context_expr, ast.Call) and
                _call_name(item.context_expr.func).endswith("TaskGroup") for item in node.items):
            taskgroup_ranges.extend((child.lineno, max(getattr(part, "end_lineno",
                                                                 getattr(part, "lineno", child.lineno))
                                                        for part in ast.walk(child)))
                                    for child in node.body)
    for idx, (token, span) in creations.items():
        # A task is joined if every reachable exit has an alias in done state.
        exit_states = [out_states[e] for e in cfg.exits if e in out_states]
        aliases = [n for st in exit_states for n, v in st.items() if token in v or "?" in v]
        taskgroup_owned = any(start <= span.line <= end for start, end in taskgroup_ranges)
        joined_all = taskgroup_owned or (bool(exit_states) and all(
            any("done" in st.get(n, ()) for n in aliases) for st in exit_states))
        was_cancelled = any("cancelled" in v for st in out_states.values() for v in st.values() if token in v)
        joined_after_cancel = any("cancelled" in out_states.get(i, {}).get(n, ()) and
                                  any("done" in out_states.get(j, {}).get(n, ()) for j in out_states)
                                  for i in cancels for n in cancels[i])
        status = "joined" if joined_all else "unknown" if any(UNKNOWN in v for st in out_states.values() for v in st.values()) else "unjoined"
        task_info.append({"id": token, "span": span, "status": status})
        key = (token, span.line)
        if not joined_all and key not in reported:
            reported.add(key)
            findings.append(Finding("potentially-unjoined-task", "warning",
                f"Task created here may reach function exit without a join (state: {status}).", fn.name, span))
        if was_cancelled and not joined_after_cancel:
            findings.append(Finding("cancel-without-join", "warning",
                "Cancellation is requested, but no termination join is visible on all paths.", fn.name, span))
        if taskgroup_owned:
            task_info[-1]["status"] = "joined"
    summary = {"name": fn.name, "span": Span.of(fn), "cfg_blocks": len(cfg.blocks),
               "tasks": task_info}
    return findings, summary


def analyze_source(source: str, filename: str = "<memory>", severity: dict[str, str] | None = None) -> Analysis:
    """Analyze source without importing or executing it."""
    tree = ast.parse(source, filename=filename)
    async_defs = [n for n in ast.walk(tree) if isinstance(n, ast.AsyncFunctionDef)]
    async_names = {n.name for n in async_defs}
    findings: list[Finding] = []
    functions: list[dict[str, Any]] = []
    for fn in sorted(async_defs, key=lambda x: (x.lineno, x.col_offset)):
        found, summary = _analyze_function(fn, async_names)
        findings.extend(found)
        functions.append(summary)
    if severity:
        findings = [Finding(f.code, severity.get(f.code, f.severity), f.message, f.function, f.span)
                    for f in findings]
    findings.sort(key=lambda f: (f.span.line, f.span.column, f.code, f.function))
    return Analysis(tuple(findings), tuple(functions))
