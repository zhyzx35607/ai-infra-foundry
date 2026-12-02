"""A small, explicitly bounded JSONPath subset."""
from __future__ import annotations

import json
import re
from dataclasses import dataclass
from typing import Any


@dataclass(frozen=True)
class Limits:
    max_depth: int = 64
    max_results: int = 10_000
    max_filter_steps: int = 100_000
    max_query_length: int = 4096

    def __post_init__(self) -> None:
        for key, value in vars(self).items():
            if value < 1:
                raise ValueError(f"{key} must be positive")


@dataclass(frozen=True)
class Operation:
    kind: str
    value: Any = None

    def describe(self) -> dict[str, Any]:
        return {"op": self.kind, **({"value": self.value} if self.value is not None else {})}


@dataclass(frozen=True)
class CompiledQuery:
    source: str
    operations: tuple[Operation, ...]


class QueryError(ValueError):
    code = "syntax_error"


class BudgetError(RuntimeError):
    code = "budget_exceeded"


class Parser:
    def __init__(self, query: str, limits: Limits):
        if len(query) > limits.max_query_length:
            raise BudgetError("query length limit exceeded")
        self.query = query
        self.i = 0

    def error(self, message: str) -> QueryError:
        return QueryError(f"{message} at offset {self.i}")

    def parse(self) -> tuple[Operation, ...]:
        if not self.query.startswith("$"):
            raise self.error("query must start with '$'")
        self.i = 1
        ops = [Operation("root")]
        while self.i < len(self.query):
            if self.query.startswith("..", self.i):
                raise self.error("recursive descent is unsupported")
            if self.query[self.i] == ".":
                self.i += 1
                if self.i < len(self.query) and self.query[self.i] == "*":
                    self.i += 1
                    ops.append(Operation("wildcard"))
                else:
                    match = re.match(r"[A-Za-z_][A-Za-z0-9_]*", self.query[self.i:])
                    if not match:
                        raise self.error("expected child name")
                    self.i += len(match.group())
                    ops.append(Operation("child", match.group()))
            elif self.query[self.i] == "[":
                ops.append(self._bracket())
            else:
                raise self.error("expected '.' or '['")
        return tuple(ops)

    def _bracket(self) -> Operation:
        self.i += 1
        if self.i >= len(self.query):
            raise self.error("unterminated bracket")
        if self.query[self.i] in "'\"":
            quote = self.query[self.i]
            self.i += 1
            begin = self.i
            while self.i < len(self.query) and self.query[self.i] != quote:
                if self.query[self.i] == "\\":
                    self.i += 1
                self.i += 1
            if self.i >= len(self.query):
                raise self.error("unterminated quoted child")
            raw = self.query[begin:self.i]
            self.i += 1
            self._close()
            try:
                value = json.loads('"' + raw.replace('"', '\\"') + '"') if quote == '"' else raw.replace("\\'", "'").replace("\\\\", "\\")
            except json.JSONDecodeError as exc:
                raise self.error("invalid quoted child") from exc
            return Operation("child", value)
        close = self.i
        quote = None
        escaped = False
        while close < len(self.query):
            char = self.query[close]
            if escaped:
                escaped = False
            elif char == "\\":
                escaped = True
            elif quote is not None:
                if char == quote:
                    quote = None
            elif char in "\'\"":
                quote = char
            elif char == "]":
                break
            close += 1
        if close >= len(self.query):
            raise self.error("unterminated bracket")
        content = self.query[self.i:close].strip()
        self.i = close + 1
        if content == "*":
            return Operation("wildcard")
        if content.startswith("?"):
            return self._filter(content[1:].strip())
        if ":" in content:
            pieces = content.split(":")
            if len(pieces) not in (2, 3):
                raise self.error("slice must have start:end[:step]")
            try:
                vals = tuple(int(part) if part.strip() else None for part in pieces)
            except ValueError as exc:
                raise self.error("slice bounds must be integers") from exc
            vals = vals + (None,) * (3 - len(vals))
            if vals[2] == 0:
                raise self.error("slice step cannot be zero")
            return Operation("slice", vals)
        try:
            return Operation("index", int(content))
        except ValueError as exc:
            raise self.error("expected integer index, slice, wildcard, or filter") from exc

    def _close(self) -> None:
        if self.i >= len(self.query) or self.query[self.i] != "]":
            raise self.error("expected ']' ")
        self.i += 1

    def _filter(self, source: str) -> Operation:
        body = source.strip()
        if body.startswith("(") and body.endswith(")"):
            body = body[1:-1].strip()
        match = re.fullmatch(r"@(?:\.([A-Za-z_][A-Za-z0-9_]*)|\[['\"]([^'\"]+)['\"]\])\s*(==|!=|<=|>=|<|>)\s*(.+)", body)
        if not match:
            raise self.error("invalid filter; expected @.field operator literal")
        field = match.group(1) or match.group(2)
        try:
            literal = json.loads(match.group(4))
        except json.JSONDecodeError as exc:
            raise self.error("filter value must be a JSON literal") from exc
        if isinstance(literal, (dict, list)):
            raise self.error("filter literal must be scalar")
        return Operation("filter", (field, match.group(3), literal))


def _limits(limits: Limits | dict[str, int] | None) -> Limits:
    return Limits(**limits) if isinstance(limits, dict) else (limits or Limits())


def compile_query(query: str, limits: Limits | dict[str, int] | None = None) -> CompiledQuery:
    active = _limits(limits)
    return CompiledQuery(query, Parser(query, active).parse())


def _compare(actual: Any, operator: str, expected: Any) -> bool:
    if type(actual) is not type(expected) and not (isinstance(actual, (int, float)) and not isinstance(actual, bool) and isinstance(expected, (int, float)) and not isinstance(expected, bool)):
        return operator == "!="
    try:
        return {"==": lambda: actual == expected, "!=": lambda: actual != expected,
                "<": lambda: actual < expected, "<=": lambda: actual <= expected,
                ">": lambda: actual > expected, ">=": lambda: actual >= expected}[operator]()
    except TypeError:
        return False


def evaluate(query: CompiledQuery | str, document: Any, limits: Limits | dict[str, int] | None = None) -> list[Any]:
    active = _limits(limits)
    compiled = compile_query(query, active) if isinstance(query, str) else query
    current = [(document, 0)]
    filter_steps = 0
    for operation in compiled.operations:
        if operation.kind == "root":
            continue
        next_nodes: list[tuple[Any, int]] = []

        def add(value: Any, depth: int, output: list[tuple[Any, int]] = next_nodes) -> None:
            if len(output) >= active.max_results:
                raise BudgetError("result limit exceeded")
            output.append((value, depth))

        for node, depth in current:
            if operation.kind == "child":
                if isinstance(node, dict) and operation.value in node:
                    add(node[operation.value], depth + 1)
            elif operation.kind == "index":
                if isinstance(node, list):
                    index = operation.value if operation.value >= 0 else len(node) + operation.value
                    if 0 <= index < len(node):
                        add(node[index], depth + 1)
            elif operation.kind == "wildcard":
                if isinstance(node, dict):
                    for value in node.values():
                        add(value, depth + 1)
                elif isinstance(node, list):
                    for value in node:
                        add(value, depth + 1)
            elif operation.kind == "slice":
                if isinstance(node, list):
                    a, b, step = operation.value
                    for value in node[slice(a, b, step)]:
                        add(value, depth + 1)
            elif operation.kind == "filter" and isinstance(node, list):
                field, operator, expected = operation.value
                for value in node:
                    filter_steps += 1
                    if filter_steps > active.max_filter_steps:
                        raise BudgetError("filter step limit exceeded")
                    if isinstance(value, dict) and field in value and _compare(value[field], operator, expected):
                        add(value, depth + 1)
        if any(depth > active.max_depth for _, depth in next_nodes):
            raise BudgetError("evaluation depth limit exceeded")
        current = next_nodes
    return [node for node, _ in current]


def explain(query: CompiledQuery | str, limits: Limits | dict[str, int] | None = None) -> dict[str, Any]:
    active = _limits(limits)
    compiled = compile_query(query, active) if isinstance(query, str) else query
    return {"query": compiled.source, "operations": [operation.describe() for operation in compiled.operations],
            "limits": {"max_depth": active.max_depth, "max_results": active.max_results,
                       "max_filter_steps": active.max_filter_steps, "max_query_length": active.max_query_length}}
