"""A small bounded parser for the documented PEP 508 marker subset."""

from __future__ import annotations

import re
from dataclasses import dataclass

MAX_EXPRESSION_LENGTH = 4096
MAX_TOKENS = 512
MAX_DEPTH = 64
VARIABLES = {
    "python_version", "python_full_version", "implementation_name", "sys_platform",
    "platform_system", "platform_machine", "os_name", "extra",
}
_TOKEN = re.compile(
    r"\s+|(?P<string>'(?:[^'\\]|\\.)*'|\"(?:[^\"\\]|\\.)*\")|"
    r"(?P<op>===|==|!=|<=|>=|<|>|\(|\))|(?P<word>[A-Za-z_][A-Za-z0-9_.-]*|\d+(?:\.\d+)*)"
)


class MarkerError(ValueError):
    """Malformed, unsupported, or over-limit marker expression."""


@dataclass(frozen=True)
class Token:
    kind: str
    value: str


def _lex(source: str) -> list[Token]:
    if len(source) > MAX_EXPRESSION_LENGTH:
        raise MarkerError(f"expression exceeds {MAX_EXPRESSION_LENGTH} characters")
    result: list[Token] = []
    position = 0
    while position < len(source):
        match = _TOKEN.match(source, position)
        if match is None:
            raise MarkerError(f"unsupported syntax at character {position}")
        position = match.end()
        if match.group(0).isspace():
            continue
        kind = "string" if match.group("string") else "op" if match.group("op") else "word"
        result.append(Token(kind, match.group(0)))
        if len(result) > MAX_TOKENS:
            raise MarkerError(f"expression exceeds {MAX_TOKENS} tokens")
    if not result:
        raise MarkerError("empty marker expression")
    return result


class _Parser:
    def __init__(self, tokens: list[Token]):
        self.tokens = tokens
        self.i = 0
        self.depth = 0

    def peek(self, value: str | None = None) -> bool:
        return self.i < len(self.tokens) and (value is None or self.tokens[self.i].value == value)

    def take(self) -> Token:
        if not self.peek():
            raise MarkerError("unexpected end of marker expression")
        token = self.tokens[self.i]
        self.i += 1
        return token

    def parse(self) -> tuple:
        expression = self.parse_or()
        if self.peek():
            raise MarkerError(f"unexpected token {self.tokens[self.i].value!r}")
        return expression

    def parse_or(self) -> tuple:
        left = self.parse_and()
        while self.peek("or"):
            self.take()
            left = ("or", left, self.parse_and())
        return left

    def parse_and(self) -> tuple:
        left = self.atom()
        while self.peek("and"):
            self.take()
            left = ("and", left, self.atom())
        return left

    def atom(self) -> tuple:
        if self.peek("("):
            self.take()
            self.depth += 1
            if self.depth > MAX_DEPTH:
                raise MarkerError(f"expression exceeds nesting limit {MAX_DEPTH}")
            value = self.parse_or()
            if not self.peek(")"):
                raise MarkerError("expected closing parenthesis")
            self.take()
            self.depth -= 1
            return value
        variable = self.take()
        if variable.kind != "word" or variable.value in {"and", "or", "in", "not"}:
            raise MarkerError("expected marker variable")
        if variable.value not in VARIABLES:
            raise MarkerError(f"unsupported marker variable {variable.value!r}")
        operator = self.take().value
        if operator == "not":
            if self.take().value != "in":
                raise MarkerError("expected 'in' after 'not'")
            operator = "not in"
        if operator not in {"==", "===", "!=", "<", "<=", ">", ">=", "in", "not in"}:
            raise MarkerError(f"unsupported comparison operator {operator!r}")
        value = self.take()
        if value.kind != "string":
            raise MarkerError("marker comparison values must be quoted strings")
        raw = value.value[1:-1]
        if "\\" in raw:
            raise MarkerError("string escapes are unsupported")
        return ("cmp", variable.value, operator, raw)


def _version(value: str) -> tuple[tuple[int, str], ...]:
    """Return a comparable release tuple without converting unbounded integers.

    A component is represented by its normalized decimal length and digits. This
    preserves integer ordering while avoiding Python's decimal-to-int digit cap
    for values supplied by environment metadata.
    """
    if not isinstance(value, str) or not re.fullmatch(r"\d+(?:\.\d+)*", value):
        raise MarkerError(f"invalid numeric version {value!r}")
    normalized = (part.lstrip("0") or "0" for part in value.split("."))
    return tuple((len(part), part) for part in normalized)


def _compare(left: str, operator: str, right: str, variable: str) -> bool:
    if operator in {"in", "not in"}:
        found = left in right
        return found if operator == "in" else not found
    if variable in {"python_version", "python_full_version"}:
        lhs, rhs = _version(left), _version(right)
        width = max(len(lhs), len(rhs))
        zero = (1, "0")
        lhs += (zero,) * (width - len(lhs))
        rhs += (zero,) * (width - len(rhs))
    else:
        lhs, rhs = left, right
    return {
        "==": lhs == rhs, "===": left == right, "!=": lhs != rhs,
        "<": lhs < rhs, "<=": lhs <= rhs, ">": lhs > rhs, ">=": lhs >= rhs,
    }[operator]


def evaluate(source: str, environment: dict[str, str], extra: str = "") -> bool:
    """Parse then evaluate a marker without executing input or accessing the network."""
    if not isinstance(source, str):
        raise MarkerError("marker expression must be a string")
    if not isinstance(environment, dict):
        raise MarkerError("marker environment must be an object")
    if not isinstance(extra, str):
        raise MarkerError("extra marker value must be a string")
    tree = _Parser(_lex(source)).parse()

    def visit(node: tuple) -> bool:
        if node[0] == "and":
            return visit(node[1]) and visit(node[2])
        if node[0] == "or":
            return visit(node[1]) or visit(node[2])
        _, variable, operator, value = node
        actual = extra if variable == "extra" else environment.get(variable)
        if actual is None:
            raise MarkerError(f"environment is missing marker variable {variable!r}")
        if not isinstance(actual, str):
            raise MarkerError(f"environment variable {variable!r} must be a string")
        return _compare(actual, operator, value, variable)

    return visit(tree)
