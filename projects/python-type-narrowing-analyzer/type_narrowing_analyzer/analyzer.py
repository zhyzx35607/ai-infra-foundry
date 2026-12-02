"""Intraprocedural type-state analysis for a deliberately small Python subset."""

from __future__ import annotations

import ast
from dataclasses import asdict, dataclass


@dataclass(frozen=True)
class Diagnostic:
    code: str
    message: str
    line: int
    column: int
    inferred_type: str
    explanation: str

    def to_dict(self) -> dict[str, object]:
        return asdict(self)


@dataclass(frozen=True)
class Type:
    members: frozenset[str]
    unknown: bool = False

    def display(self) -> str:
        if self.unknown:
            return "unknown"
        return " | ".join(sorted(self.members)) if self.members else "Never"

    def join(self, other: Type) -> Type:
        return Type(self.members | other.members, self.unknown or other.unknown)


def _annotation(node: ast.expr) -> Type:
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.BitOr):
        return Type(_annotation(node.left).members | _annotation(node.right).members)
    if isinstance(node, ast.Subscript) and _name(node.value) in {"Union", "Optional"}:
        values = node.slice.elts if isinstance(node.slice, ast.Tuple) else [node.slice]
        members = set().union(*(_annotation(value).members for value in values))
        return Type(frozenset(members | ({"None"} if _name(node.value) == "Optional" else set())))
    if isinstance(node, ast.Constant) and node.value is None:
        return Type(frozenset({"None"}))
    name = _name(node)
    return Type(frozenset({name}) if name else frozenset(), unknown=not bool(name))


def _name(node: ast.AST) -> str | None:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        parent = _name(node.value)
        return f"{parent}.{node.attr}" if parent else node.attr
    return None


def _isinstance_test(node: ast.expr) -> tuple[str, set[str]] | None:
    if not isinstance(node, ast.Call) or _name(node.func) != "isinstance" or len(node.args) != 2:
        return None
    subject = _name(node.args[0])
    target = node.args[1]
    targets = target.elts if isinstance(target, ast.Tuple) else [target]
    names = {_name(item) for item in targets}
    return (subject, {name for name in names if name}) if subject else None


class Analyzer:
    def __init__(self, filename: str):
        self.filename = filename
        self.diagnostics: list[Diagnostic] = []
        self.classes: dict[str, set[str]] = {}

    def report(self, node: ast.AST, code: str, message: str, inferred: Type, reason: str) -> None:
        self.diagnostics.append(
            Diagnostic(code, message, node.lineno, node.col_offset + 1, inferred.display(), reason)
        )

    def visit_block(self, statements: list[ast.stmt], state: dict[str, Type]) -> dict[str, Type]:
        current = state.copy()
        for statement in statements:
            current = self.visit_statement(statement, current)
        return current

    def visit_statement(self, node: ast.stmt, state: dict[str, Type]) -> dict[str, Type]:
        if isinstance(node, ast.ClassDef):
            fields: set[str] = set()
            for item in node.body:
                if isinstance(item, ast.AnnAssign) and isinstance(item.target, ast.Name):
                    fields.add(item.target.id)
            self.classes[node.name] = fields
            return state
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            local: dict[str, Type] = {}
            for arg in [*node.args.posonlyargs, *node.args.args, *node.args.kwonlyargs]:
                if arg.annotation:
                    local[arg.arg] = _annotation(arg.annotation)
            self.visit_block(node.body, local)
            return state
        if isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
            state[node.target.id] = _annotation(node.annotation)
            return state
        if isinstance(node, ast.Assign):
            for target in node.targets:
                if isinstance(target, ast.Name) and isinstance(node.value, ast.Name):
                    state[target.id] = state.get(node.value.id, Type(frozenset(), unknown=True))
            return state
        if isinstance(node, ast.If):
            test = _isinstance_test(node.test)
            if test:
                subject, selected = test
                original = state.get(subject, Type(frozenset(), unknown=True))
                true_state, false_state = state.copy(), state.copy()
                narrowed = original.members & selected
                rejected = original.members - selected
                true_state[subject] = Type(frozenset(narrowed), original.unknown)
                false_state[subject] = Type(frozenset(rejected), original.unknown)
                left = self.visit_block(node.body, true_state)
                right = self.visit_block(node.orelse, false_state)
            else:
                left = self.visit_block(node.body, state.copy())
                right = self.visit_block(node.orelse, state.copy())
            return {
                key: left.get(key, value).join(right.get(key, value))
                for key, value in state.items()
            } | {
                key: left[key].join(right[key]) for key in left.keys() & right.keys() - state.keys()
            }
        if isinstance(node, ast.Match):
            subject = _name(node.subject)
            original = state.get(subject or "", Type(frozenset(), unknown=True))
            covered: set[str] = set()
            branches: list[dict[str, Type]] = []
            has_wildcard = False
            for case in node.cases:
                pattern = case.pattern
                names: set[str] = set()
                if isinstance(pattern, ast.MatchClass):
                    class_name = _name(pattern.cls)
                    if class_name:
                        names.add(class_name)
                elif isinstance(pattern, ast.MatchValue):
                    name = _name(pattern.value)
                    if name:
                        names.add(name)
                elif isinstance(pattern, ast.MatchAs) and pattern.pattern is None:
                    has_wildcard = True
                    names.update(original.members)
                covered |= names
                branch = state.copy()
                if subject:
                    branch[subject] = Type(frozenset(original.members & names), original.unknown)
                branches.append(self.visit_block(case.body, branch))
            missing = original.members - covered
            if missing and not has_wildcard:
                self.report(
                    node,
                    "non-exhaustive-match",
                    f"match does not handle {', '.join(sorted(missing))}",
                    Type(frozenset(missing)),
                    "Unmatched union members can reach no case body.",
                )
            if not branches:
                return state
            merged = branches[0]
            for branch in branches[1:]:
                merged = {
                    key: merged[key].join(branch[key]) for key in merged.keys() & branch.keys()
                }
            return state | merged
        if isinstance(node, ast.Expr):
            self.visit_expression(node.value, state)
            return state
        if isinstance(node, ast.Return):
            if node.value:
                self.visit_expression(node.value, state)
            return state
        if isinstance(node, ast.Raise):
            if node.exc:
                self.visit_expression(node.exc, state)
            return state
        if isinstance(node, (ast.For, ast.AsyncFor, ast.While)):
            self.report(
                node,
                "unsupported-syntax",
                f"unsupported control-flow statement {type(node).__name__}",
                Type(frozenset(), unknown=True),
                "Loop state and iteration counts are outside the supported subset.",
            )
            return state
        if isinstance(node, (ast.Try, ast.With, ast.AsyncWith, ast.TryStar)):
            self.report(
                node,
                "unsupported-syntax",
                f"unsupported control-flow statement {type(node).__name__}",
                Type(frozenset(), unknown=True),
                "This statement is outside the supported intraprocedural subset.",
            )
            return state
        for child in ast.iter_child_nodes(node):
            if isinstance(child, ast.expr):
                self.visit_expression(child, state)
        return state

    def visit_expression(self, node: ast.expr, state: dict[str, Type]) -> Type:
        if isinstance(node, ast.Name):
            return state.get(node.id, Type(frozenset(), unknown=True))
        if isinstance(node, ast.Attribute):
            base = self.visit_expression(node.value, state)
            unsafe = {
                member
                for member in base.members
                if member in self.classes and node.attr not in self.classes[member]
            }
            if unsafe or base.unknown:
                self.report(
                    node,
                    "unsafe-member-access",
                    f"member '{node.attr}' is not available on every inferred type",
                    base,
                    f"Access is evaluated with inferred type {base.display()}.",
                )
            return Type(frozenset(), unknown=True)
        if isinstance(node, ast.Call):
            for arg in node.args:
                self.visit_expression(arg, state)
            return Type(frozenset(), unknown=True)
        for child in ast.iter_child_nodes(node):
            if isinstance(child, ast.expr):
                self.visit_expression(child, state)
        return Type(frozenset(), unknown=True)


def analyze(source: str, filename: str = "<string>") -> list[Diagnostic]:
    """Analyze source and return deterministically source-ordered diagnostics."""
    try:
        module = ast.parse(source, filename=filename)
    except SyntaxError as exc:
        return [
            Diagnostic(
                "syntax-error",
                exc.msg,
                exc.lineno or 1,
                exc.offset or 1,
                "unknown",
                "Python could not parse this source file.",
            )
        ]
    analyzer = Analyzer(filename)
    analyzer.visit_block(module.body, {})
    return sorted(analyzer.diagnostics, key=lambda item: (item.line, item.column, item.code))
