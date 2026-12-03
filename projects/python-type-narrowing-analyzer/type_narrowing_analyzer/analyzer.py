"""Bounded intraprocedural type and reachability analysis for Python ASTs."""
from __future__ import annotations

import ast
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

MAX_SOURCE_BYTES = 1_000_000
MAX_AST_NODES = 100_000
MAX_FILES = 2_000


@dataclass
class Fact:
    # None means an open domain. Empty sets denote an impossible path.
    types: frozenset[str] | None = None
    literals: frozenset[object] | None = None

    def copy(self) -> "Fact":
        return Fact(self.types, self.literals)


@dataclass
class State:
    facts: dict[str, Fact] = field(default_factory=dict)
    reachable: bool = True

    def copy(self) -> "State":
        return State({key: fact.copy() for key, fact in self.facts.items()}, self.reachable)


def _literal_type(value: object) -> str:
    if value is None:
        return "NoneType"
    if isinstance(value, bool):
        return "bool"
    if isinstance(value, int):
        return "int"
    if isinstance(value, float):
        return "float"
    if isinstance(value, str):
        return "str"
    if isinstance(value, bytes):
        return "bytes"
    return type(value).__name__


def _name(node: ast.AST) -> str | None:
    return node.id if isinstance(node, ast.Name) else None


def _union(left: Fact, right: Fact) -> Fact:
    types = None if left.types is None or right.types is None else left.types | right.types
    literals = None if left.literals is None or right.literals is None else left.literals | right.literals
    return Fact(types, literals)


class Analyzer:
    def __init__(self, filename: str) -> None:
        self.filename = filename
        self.findings: list[dict[str, Any]] = []
        self.diagnostics: list[dict[str, Any]] = []
        self._seen: set[tuple[str, int, int]] = set()
        self._unknown_seen: set[tuple[int, int, str]] = set()

    def finding(self, node: ast.AST, rule: str, message: str) -> None:
        line = getattr(node, "lineno", 1)
        column = getattr(node, "col_offset", 0)
        key = (rule, line, column)
        if key in self._seen:
            return
        self._seen.add(key)
        self.findings.append({"rule_id": rule, "file": self.filename, "line": line,
                              "column": column, "end_line": getattr(node, "end_lineno", line),
                              "end_column": getattr(node, "end_col_offset", column), "message": message})

    def unknown(self, node: ast.AST, message: str, variable: str | None = None) -> None:
        line, column = getattr(node, "lineno", 1), getattr(node, "col_offset", 0)
        key = (line, column, message)
        if key in self._unknown_seen:
            return
        self._unknown_seen.add(key)
        self.diagnostics.append({"file": self.filename, "line": line, "column": column,
                                 "kind": "unknown-flow", "variable": variable, "message": message})

    def dead(self, node: ast.AST, message: str = "branch is unreachable under known facts") -> None:
        self.finding(node, "TN100", message)

    @staticmethod
    def type_set(node: ast.expr) -> frozenset[str] | None:
        items = list(node.elts) if isinstance(node, ast.Tuple) else [node]
        result: set[str] = set()
        builtins = {"int", "str", "float", "bool", "bytes", "list", "dict", "tuple", "set",
                    "object", "type", "complex"}
        for item in items:
            if isinstance(item, ast.Name) and item.id in builtins:
                result.add(item.id)
            elif isinstance(item, ast.Name) and item.id == "NoneType":
                result.add("NoneType")
            else:
                return None
        return frozenset(result) if result else None

    @staticmethod
    def _compatible(left: str, right: str) -> bool:
        # object accepts every value. bool is a subclass of int, so int may include bool.
        if left == "object" or right == "object" or left == right:
            return True
        return (left, right) in {("int", "bool"), ("bool", "int")}

    @staticmethod
    def _covered(actual: str, tested: str) -> bool:
        """Whether every value represented by actual is accepted by tested."""
        return tested == "object" or actual == tested or (actual == "bool" and tested == "int")

    def _possible_types(self, current: frozenset[str] | None, tested: frozenset[str]) -> bool:
        if current is None:
            return True
        return any(self._compatible(a, b) for a in current for b in tested)

    def check(self, expr: ast.expr, state: State) -> None:
        """Report impossible and implied atoms using the facts at their evaluation point."""
        if isinstance(expr, ast.UnaryOp) and isinstance(expr.op, ast.Not):
            self.check(expr.operand, state)
            return
        if isinstance(expr, ast.BoolOp):
            current = state.copy()
            for item in expr.values:
                self.check(item, current)
                current = self.refine(item, current, isinstance(expr.op, ast.And))[0 if isinstance(expr.op, ast.And) else 1]
            return
        if isinstance(expr, ast.Call) and isinstance(expr.func, ast.Name) and expr.func.id == "isinstance" and len(expr.args) == 2:
            name, tested = _name(expr.args[0]), self.type_set(expr.args[1])
            fact = state.facts.get(name) if name else None
            if fact is None or tested is None:
                return
            if fact.types is not None and not self._possible_types(fact.types, tested):
                self.finding(expr, "TN101", f"isinstance check for {name} is impossible")
            elif fact.types is not None and all(any(self._covered(actual, accepted) for accepted in tested) for actual in fact.types):
                self.finding(expr, "TN102", f"isinstance check for {name} is already implied")
            return
        if isinstance(expr, ast.Compare) and len(expr.ops) == len(expr.comparators) == 1:
            left, right = expr.left, expr.comparators[0]
            name = _name(left) or _name(right)
            value_node = right if _name(left) else left
            fact = state.facts.get(name) if name else None
            if fact is None or not isinstance(value_node, ast.Constant) or fact.literals is None:
                return
            op = expr.ops[0]
            if not isinstance(op, (ast.Eq, ast.NotEq, ast.Is, ast.IsNot)):
                return
            equal = isinstance(op, (ast.Eq, ast.Is))
            value = value_node.value
            impossible = (equal and value not in fact.literals) or (not equal and fact.literals == frozenset({value}))
            implied = (equal and fact.literals == frozenset({value})) or (not equal and value not in fact.literals)
            if impossible:
                self.finding(expr, "TN101", f"comparison for {name} is impossible")
            elif implied:
                self.finding(expr, "TN102", f"comparison for {name} is already implied")

    def refine_atom(self, expr: ast.expr, state: State, truth: bool) -> State:
        out = state.copy()
        if not out.reachable:
            return out
        if isinstance(expr, ast.UnaryOp) and isinstance(expr.op, ast.Not):
            return self.refine_atom(expr.operand, out, not truth)
        if isinstance(expr, ast.Call) and isinstance(expr.func, ast.Name) and expr.func.id == "isinstance" and len(expr.args) == 2:
            name, accepted = _name(expr.args[0]), self.type_set(expr.args[1])
            if name and accepted:
                old = out.facts.get(name, Fact())
                if truth:
                    new_types = accepted if old.types is None else frozenset(
                        actual for actual in old.types if any(self._compatible(actual, test) for test in accepted))
                else:
                    # Removing a supertype from a finite set is unsafe (e.g. object). Retain
                    # only when the tested types are exact concrete builtin alternatives.
                    if old.types is None or "object" in accepted or "int" in accepted:
                        new_types = old.types
                    else:
                        new_types = frozenset(actual for actual in old.types
                                              if not any(self._covered(actual, test) for test in accepted))
                out.facts[name] = Fact(new_types, old.literals)
                if new_types == frozenset():
                    out.reachable = False
            return out
        if isinstance(expr, ast.Compare) and len(expr.ops) == len(expr.comparators) == 1:
            left, right = expr.left, expr.comparators[0]
            name = _name(left) or _name(right)
            value_node = right if _name(left) else left
            op = expr.ops[0]
            if name and isinstance(value_node, ast.Constant) and isinstance(op, (ast.Eq, ast.NotEq, ast.Is, ast.IsNot)):
                equal = isinstance(op, (ast.Eq, ast.Is)) == truth
                old = out.facts.get(name, Fact())
                value = value_node.value
                literals = frozenset({value}) if equal else (None if old.literals is None else old.literals - {value})
                if old.literals is not None and equal:
                    literals = old.literals & {value}
                types = old.types
                if value is None:
                    if equal:
                        types = frozenset({"NoneType"}) if old.types is None else old.types & {"NoneType"}
                    elif old.types is not None:
                        types = old.types - {"NoneType"}
                out.facts[name] = Fact(types, literals)
                if literals == frozenset() or types == frozenset():
                    out.reachable = False
            return out
        return out

    def refine(self, expr: ast.expr, state: State, truth: bool) -> tuple[State, State]:
        self.check(expr, state)
        if isinstance(expr, ast.UnaryOp) and isinstance(expr.op, ast.Not):
            no, yes = self.refine(expr.operand, state, not truth)
            return yes, no
        if isinstance(expr, ast.BoolOp) and isinstance(expr.op, ast.And):
            current = state.copy()
            failures: list[State] = []
            for item in expr.values:
                yes, no = self.refine(item, current, True)
                failures.append(no)
                current = yes
            return current, self.merge(failures)
        if isinstance(expr, ast.BoolOp) and isinstance(expr.op, ast.Or):
            current = state.copy()
            successes: list[State] = []
            for item in expr.values:
                yes, no = self.refine(item, current, False)
                successes.append(yes)
                current = no
            return self.merge(successes), current
        return self.refine_atom(expr, state, True), self.refine_atom(expr, state, False)

    def merge(self, states: list[State]) -> State:
        reachable = [state for state in states if state.reachable]
        if not reachable:
            return State(reachable=False)
        keys = set.intersection(*(set(state.facts) for state in reachable))
        merged = State()
        for key in keys:
            fact = reachable[0].facts[key]
            for state in reachable[1:]:
                fact = _union(fact, state.facts[key])
            merged.facts[key] = fact
        return merged

    def block(self, statements: list[ast.stmt], state: State) -> State:
        current = state.copy()
        for stmt in statements:
            if not current.reachable:
                self.dead(stmt, "statement is unreachable after a terminating or contradictory path")
                break
            current = self.statement(stmt, current)
        return current

    def statement(self, node: ast.stmt, state: State) -> State:
        out = state.copy()
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            # Function parameters begin with unknown domains.
            self.block(node.body, State())
            return out
        if isinstance(node, ast.If):
            yes, no = self.refine(node.test, out, True)
            if not yes.reachable:
                self.dead(node, "if body is unreachable: predicate is definitely false")
                self.finding(node.test, "TN101", "predicate is definitely false")
            if not no.reachable:
                self.finding(node.test, "TN101", "predicate is definitely true")
                if node.orelse:
                    self.dead(node, "else branch is unreachable: predicate is definitely true")
            a = self.block(node.body, yes) if yes.reachable else yes
            b = self.block(node.orelse, no) if no.reachable else no
            if not node.orelse:
                b = no
            if not a.reachable:
                return b
            if not b.reachable:
                return a
            return self.merge([a, b])
        if isinstance(node, ast.Return):
            if node.value:
                self.expression(node.value, out)
            out.reachable = False
            return out
        if isinstance(node, (ast.Raise, ast.Break, ast.Continue)):
            out.reachable = False
            return out
        if isinstance(node, (ast.Assign, ast.AnnAssign, ast.NamedExpr)):
            value = node.value
            if value:
                self.expression(value, out)
            targets = node.targets if isinstance(node, ast.Assign) else [node.target]
            for target in targets:
                name = _name(target)
                if not name:
                    continue
                if isinstance(value, ast.Constant):
                    out.facts[name] = Fact(frozenset({_literal_type(value.value)}), frozenset({value.value}))
                elif isinstance(value, ast.Name) and value.id in out.facts:
                    out.facts[name] = out.facts[value.id].copy()
                elif isinstance(value, ast.Call) and isinstance(value.func, ast.Name) and value.func.id in {
                    "int", "str", "float", "bool", "list", "dict", "tuple", "set"
                }:
                    out.facts[name] = Fact(frozenset({value.func.id}), None)
                else:
                    out.facts.pop(name, None)
                    self.unknown(node, "assignment value has a dynamic or unsupported type", name)
            return out
        if isinstance(node, ast.Expr):
            self.expression(node.value, out)
            return out
        if isinstance(node, (ast.With, ast.AsyncWith, ast.Try, ast.For, ast.AsyncFor, ast.While, ast.Match)):
            self.unknown(node, f"unsupported control-flow construct: {type(node).__name__}")
            # Analyze for local diagnostics with empty facts, and invalidate facts afterward.
            for child in ast.iter_child_nodes(node):
                if isinstance(child, ast.stmt):
                    self.block([child], State())
            return State()
        if isinstance(node, ast.Delete):
            for target in node.targets:
                name = _name(target)
                if name:
                    out.facts.pop(name, None)
            return out
        for child in ast.iter_child_nodes(node):
            if isinstance(child, ast.expr):
                self.expression(child, out)
        return out

    def expression(self, node: ast.expr, state: State) -> None:
        if isinstance(node, ast.Call):
            for arg in node.args:
                name = _name(arg)
                if name in state.facts:
                    state.facts.pop(name, None)
                    self.unknown(node, "tracked value passed to a call may be mutated", name)
                self.expression(arg, state)
            for keyword in node.keywords:
                self.expression(keyword.value, state)
        elif isinstance(node, ast.Await):
            state.facts.clear()
            self.unknown(node, "await may change program state across suspension")
            self.expression(node.value, state)
        elif isinstance(node, ast.Lambda):
            return
        else:
            for child in ast.iter_child_nodes(node):
                if isinstance(child, ast.expr):
                    self.expression(child, state)

    def run(self, tree: ast.Module) -> dict[str, Any]:
        self.block(tree.body, State())
        self.findings.sort(key=lambda item: (item["line"], item["column"], item["rule_id"]))
        self.diagnostics.sort(key=lambda item: (item["line"], item["column"], item["message"]))
        return {"file": self.filename, "findings": self.findings, "diagnostics": self.diagnostics}


def analyze_source(source: str, filename: str = "<string>") -> dict[str, Any]:
    if len(source.encode("utf-8")) > MAX_SOURCE_BYTES:
        return {"file": filename, "findings": [], "diagnostics": [{"file": filename, "line": 1, "column": 0,
                "kind": "unknown-flow", "message": f"source exceeds {MAX_SOURCE_BYTES} byte limit"}]}
    try:
        tree = ast.parse(source, filename=filename)
    except (SyntaxError, ValueError) as exc:
        return {"file": filename, "findings": [], "diagnostics": [{"file": filename,
                "line": getattr(exc, "lineno", 1) or 1, "column": max((getattr(exc, "offset", 1) or 1) - 1, 0),
                "kind": "parse-error", "message": str(exc)}]}
    if sum(1 for _ in ast.walk(tree)) > MAX_AST_NODES:
        return {"file": filename, "findings": [], "diagnostics": [{"file": filename, "line": 1, "column": 0,
                "kind": "unknown-flow", "message": f"AST exceeds {MAX_AST_NODES} node limit"}]}
    return Analyzer(filename).run(tree)


def scan_paths(paths: list[str | Path]) -> dict[str, Any]:
    files: list[Path] = []
    for item in paths:
        path = Path(item)
        if path.is_dir():
            files.extend(path.rglob("*.py"))
        elif path.suffix == ".py":
            files.append(path)
    unique = sorted({path.resolve() for path in files})[:MAX_FILES]
    results = []
    for path in unique:
        try:
            source = path.read_text(encoding="utf-8", errors="replace")
        except OSError as exc:
            results.append({"file": str(path), "findings": [], "diagnostics": [{"file": str(path), "line": 1,
                             "column": 0, "kind": "read-error", "message": str(exc)}]})
        else:
            results.append(analyze_source(source, str(path)))
    return {"results": results, "findings": [item for result in results for item in result["findings"]],
            "diagnostics": [item for result in results for item in result["diagnostics"]]}
