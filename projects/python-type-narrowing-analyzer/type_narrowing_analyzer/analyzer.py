"""Bounded intraprocedural type and reachability analysis for Python ASTs."""
from __future__ import annotations

import ast
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

MAX_SOURCE_BYTES = 1_000_000
MAX_AST_NODES = 100_000
MAX_FILES = 2_000

# Abstract types are normalized strings. Unknown is represented by an open domain,
# never by an empty set; the empty set therefore proves an impossible path.
@dataclass
class Fact:
    types: frozenset[str] | None = None
    literals: frozenset[object] | None = None

    def copy(self) -> "Fact":
        return Fact(self.types, self.literals)

@dataclass
class State:
    facts: dict[str, Fact] = field(default_factory=dict)
    uncertain: set[str] = field(default_factory=set)
    reachable: bool = True

    def copy(self) -> "State":
        return State({k: v.copy() for k, v in self.facts.items()}, self.uncertain.copy(), self.reachable)


def _typename(value: object) -> str:
    if value is None: return "NoneType"
    if value is bool: return "bool"
    return value.__name__ if isinstance(value, type) else type(value).__name__


def _name(node: ast.AST) -> str | None:
    return node.id if isinstance(node, ast.Name) else None


def _same(left: Fact, right: Fact) -> Fact:
    types = None if left.types is None or right.types is None else left.types | right.types
    literals = None if left.literals is None or right.literals is None else left.literals | right.literals
    return Fact(types, literals)


class Analyzer:
    def __init__(self, filename: str) -> None:
        self.filename = filename
        self.findings: list[dict[str, Any]] = []
        self.diagnostics: list[dict[str, Any]] = []
        self._seen: set[tuple[str, int, int]] = set()
        self._reported_unknown: set[tuple[int, str]] = set()

    def finding(self, node: ast.AST, rule: str, message: str) -> None:
        line, col = getattr(node, "lineno", 1), getattr(node, "col_offset", 0)
        key = (rule, line, col)
        if key in self._seen: return
        self._seen.add(key)
        self.findings.append({"rule_id": rule, "file": self.filename, "line": line,
                              "column": col, "end_line": getattr(node, "end_lineno", line),
                              "end_column": getattr(node, "end_col_offset", col), "message": message})

    def unknown(self, node: ast.AST, message: str, variable: str | None = None) -> None:
        key = (getattr(node, "lineno", 1), message)
        if key in self._reported_unknown: return
        self._reported_unknown.add(key)
        self.diagnostics.append({"file": self.filename, "line": key[0],
            "column": getattr(node, "col_offset", 0), "kind": "unknown-flow",
            "variable": variable, "message": message})

    def dead(self, node: ast.AST, message: str = "branch is unreachable under the known type and literal facts") -> None:
        self.finding(node, "TN100", message)

    def check(self, node: ast.expr, state: State) -> None:
        """Report definitely impossible predicates and checks implied by current facts."""
        if isinstance(node, ast.UnaryOp) and isinstance(node.op, ast.Not):
            self.check(node.operand, state); return
        if isinstance(node, ast.BoolOp):
            for value in node.values: self.check(value, state)
            return
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id == "isinstance" and len(node.args) == 2:
            name = _name(node.args[0]); fact = state.facts.get(name) if name else None
            types = self.type_set(node.args[1])
            if fact and types:
                if fact.types is not None and not (fact.types & types):
                    self.finding(node, "TN101", f"isinstance check for {name} is impossible")
                elif fact.types is not None and fact.types <= types:
                    self.finding(node, "TN102", f"isinstance check for {name} is already implied")
        elif isinstance(node, ast.Compare) and len(node.ops) == 1 and len(node.comparators) == 1:
            left, right = node.left, node.comparators[0]
            name = _name(left) or _name(right)
            value_node = right if _name(left) else left
            fact = state.facts.get(name) if name else None
            if fact and isinstance(value_node, ast.Constant) and fact.literals is not None:
                value = value_node.value
                equal = isinstance(node.ops[0], (ast.Eq, ast.Is))
                unequal = isinstance(node.ops[0], (ast.NotEq, ast.IsNot))
                if equal and value not in fact.literals or unequal and fact.literals == frozenset({value}):
                    self.finding(node, "TN101", f"comparison for {name} is impossible")
                elif equal and fact.literals == frozenset({value}) or unequal and value not in fact.literals:
                    self.finding(node, "TN102", f"comparison for {name} is already implied")

    def type_set(self, node: ast.expr) -> frozenset[str] | None:
        names: list[ast.expr] = list(node.elts) if isinstance(node, ast.Tuple) else [node]
        result: set[str] = set()
        for item in names:
            if isinstance(item, ast.Name) and item.id in {"int", "str", "float", "bool", "bytes", "list", "dict", "tuple", "set", "object", "type", "complex"}:
                result.add(item.id)
            elif isinstance(item, ast.Name) and item.id == "NoneType": result.add("NoneType")
            else: return None
        return frozenset(result) if result else None

    def refine_atom(self, expr: ast.expr, state: State, truth: bool) -> State:
        out = state.copy()
        if not out.reachable: return out
        if isinstance(expr, ast.UnaryOp) and isinstance(expr.op, ast.Not):
            return self.refine(expr.operand, out, not truth)[0]
        if isinstance(expr, ast.Call) and isinstance(expr.func, ast.Name) and expr.func.id == "isinstance" and len(expr.args) == 2:
            name = _name(expr.args[0]); accepted = self.type_set(expr.args[1])
            if name and accepted:
                old = out.facts.get(name, Fact())
                if truth:
                    new_types = accepted if old.types is None else old.types & accepted
                else:
                    new_types = None if old.types is None else old.types - accepted
                out.facts[name] = Fact(new_types, old.literals)
                if new_types == frozenset(): out.reachable = False
            return out
        if isinstance(expr, ast.Compare) and len(expr.ops) == 1 and len(expr.comparators) == 1:
            left, right = expr.left, expr.comparators[0]
            name = _name(left) or _name(right); value_node = right if _name(left) else left
            op = expr.ops[0]
            if name and isinstance(value_node, ast.Constant) and isinstance(op, (ast.Eq, ast.NotEq, ast.Is, ast.IsNot)):
                is_equal = isinstance(op, (ast.Eq, ast.Is)) == truth
                old = out.facts.get(name, Fact())
                value = value_node.value
                literals = frozenset({value}) if is_equal else (None if old.literals is None else old.literals - {value})
                if old.literals is not None and is_equal: literals = old.literals & {value}
                types = old.types
                if value is None:
                    types = frozenset({"NoneType"}) if is_equal else (None if old.types is None else old.types - {"NoneType"})
                out.facts[name] = Fact(types, literals)
                if literals == frozenset() or types == frozenset(): out.reachable = False
            return out
        return out

    def refine(self, expr: ast.expr, state: State, truth: bool) -> tuple[State, State]:
        """Return (true-state, false-state); Boolean structure preserves path facts."""
        self.check(expr, state)
        if isinstance(expr, ast.UnaryOp) and isinstance(expr.op, ast.Not):
            no, yes = self.refine(expr.operand, state, not truth)
            return yes, no
        if isinstance(expr, ast.BoolOp) and isinstance(expr.op, ast.And):
            if truth:
                current = state.copy()
                for item in expr.values: current = self.refine_atom_tree(item, current, True)
                return current, state.copy()
            # false is the union of paths where each successive operand fails
            failures: list[State] = []; current = state.copy()
            for item in expr.values:
                yes, no = self.refine(item, current, True); failures.append(no); current = yes
            return state.copy(), self.merge(failures)
        if isinstance(expr, ast.BoolOp) and isinstance(expr.op, ast.Or):
            if not truth:
                current = state.copy()
                for item in expr.values: current = self.refine_atom_tree(item, current, False)
                return state.copy(), current
            successes: list[State] = []; current = state.copy()
            for item in expr.values:
                yes, no = self.refine(item, current, False); successes.append(yes); current = no
            return self.merge(successes), state.copy()
        yes = self.refine_atom(expr, state, True); no = self.refine_atom(expr, state, False)
        return yes, no

    def refine_atom_tree(self, expr: ast.expr, state: State, truth: bool) -> State:
        return self.refine(expr, state, truth)[0 if truth else 1]

    def merge(self, states: list[State]) -> State:
        reachable = [s for s in states if s.reachable]
        if not reachable: return State(reachable=False)
        keys = set.intersection(*(set(s.facts) for s in reachable)) if reachable else set()
        merged = State(uncertain=set.union(*(s.uncertain for s in reachable)))
        for key in keys:
            fact = reachable[0].facts[key]
            for state in reachable[1:]: fact = _same(fact, state.facts[key])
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
            self.block(node.body, State())
            return out
        if isinstance(node, ast.If):
            yes, no = self.refine(node.test, out, True)
            if not yes.reachable:
                self.dead(node, "if body is unreachable: predicate is definitely false")
                self.finding(node.test, "TN101", "predicate is definitely false")
            if not no.reachable:
                self.finding(node.test, "TN101", "predicate is definitely true")
                if node.orelse: self.dead(node, "else branch is unreachable: predicate is definitely true")
            a = self.block(node.body, yes) if yes.reachable else yes
            b = self.block(node.orelse, no) if no.reachable else no
            if not node.orelse: b = no
            if not a.reachable: return b
            if not b.reachable: return a
            return self.merge([a, b])
        if isinstance(node, ast.Return):
            if node.value: self.expression(node.value, out)
            out.reachable = False; return out
        if isinstance(node, (ast.Raise, ast.Break, ast.Continue)):
            out.reachable = False; return out
        if isinstance(node, (ast.Assign, ast.AnnAssign, ast.NamedExpr)):
            value = node.value
            if value: self.expression(value, out)
            targets = node.targets if isinstance(node, ast.Assign) else [node.target]
            for target in targets:
                name = _name(target)
                if name:
                    if isinstance(value, ast.Constant): out.facts[name] = Fact(frozenset({_typename(value.value)}), frozenset({value.value}))
                    elif isinstance(value, ast.Name) and value.id in out.facts: out.facts[name] = out.facts[value.id].copy()
                    elif isinstance(value, ast.Call) and isinstance(value.func, ast.Name) and value.func.id in {"int", "str", "float", "bool", "list", "dict", "tuple", "set"}:
                        out.facts[name] = Fact(frozenset({value.func.id}), None)
                    else:
                        out.facts.pop(name, None); out.uncertain.add(name)
                        self.unknown(node, "assignment value has a dynamic or unsupported type", name)
            return out
        if isinstance(node, ast.Expr): self.expression(node.value, out); return out
        if isinstance(node, (ast.With, ast.AsyncWith, ast.Try, ast.For, ast.AsyncFor, ast.While, ast.Match)):
            # Analyze bodies for local findings, but do not claim post-construct facts.
            self.unknown(node, f"unsupported control-flow construct: {type(node).__name__}")
            for child in ast.iter_child_nodes(node):
                if isinstance(child, ast.stmt): self.block([child], out.copy())
            return State(uncertain=out.uncertain | {"<flow>"})
        if isinstance(node, ast.Delete):
            for target in node.targets:
                name = _name(target)
                if name: out.facts.pop(name, None)
            return out
        for child in ast.iter_child_nodes(node):
            if isinstance(child, ast.expr): self.expression(child, out)
        return out

    def expression(self, node: ast.expr, state: State) -> None:
        if isinstance(node, ast.Call):
            # Calls may mutate any global or aliased object; local scalar facts stay valid,
            # but passing a tracked variable by reference makes it unknown conservatively.
            for arg in node.args:
                name = _name(arg)
                if name and name in state.facts:
                    state.facts.pop(name, None); state.uncertain.add(name)
                    self.unknown(node, "tracked value passed to a call may be mutated", name)
                self.expression(arg, state)
            for kw in node.keywords: self.expression(kw.value, state)
        elif isinstance(node, ast.Await):
            self.unknown(node, "await may change program state across suspension")
            self.expression(node.value, state)
        elif isinstance(node, ast.Lambda): return
        else:
            for child in ast.iter_child_nodes(node):
                if isinstance(child, ast.expr): self.expression(child, state)

    def run(self, tree: ast.Module) -> dict[str, Any]:
        self.block(tree.body, State())
        self.findings.sort(key=lambda x: (x["line"], x["column"], x["rule_id"]))
        self.diagnostics.sort(key=lambda x: (x["line"], x["column"], x["message"]))
        return {"file": self.filename, "findings": self.findings, "diagnostics": self.diagnostics}


def analyze_source(source: str, filename: str = "<string>") -> dict[str, Any]:
    if len(source.encode("utf-8")) > MAX_SOURCE_BYTES:
        return {"file": filename, "findings": [], "diagnostics": [{"file": filename, "line": 1, "column": 0,
                "kind": "unknown-flow", "message": f"source exceeds {MAX_SOURCE_BYTES} byte limit"}]}
    try: tree = ast.parse(source, filename=filename)
    except (SyntaxError, ValueError) as exc:
        return {"file": filename, "findings": [], "diagnostics": [{"file": filename,
                "line": getattr(exc, "lineno", 1) or 1, "column": getattr(exc, "offset", 0) or 0,
                "kind": "parse-error", "message": str(exc)}]}
    if sum(1 for _ in ast.walk(tree)) > MAX_AST_NODES:
        return {"file": filename, "findings": [], "diagnostics": [{"file": filename, "line": 1, "column": 0,
                "kind": "unknown-flow", "message": f"AST exceeds {MAX_AST_NODES} node limit"}]}
    return Analyzer(filename).run(tree)


def scan_paths(paths: list[str | Path]) -> dict[str, Any]:
    files: list[Path] = []
    for item in paths:
        path = Path(item)
        if path.is_dir(): files.extend(path.rglob("*.py"))
        elif path.suffix == ".py": files.append(path)
    unique = sorted({p.resolve() for p in files})[:MAX_FILES]
    results = [analyze_source(path.read_text(encoding="utf-8", errors="replace"), str(path)) for path in unique]
    return {"results": results, "findings": [f for result in results for f in result["findings"]],
            "diagnostics": [d for result in results for d in result["diagnostics"]]}
