"""Bounded, non-executing regex structure analysis."""

from __future__ import annotations

from dataclasses import dataclass, field


@dataclass(frozen=True)
class PatternRisk:
    start: int
    end: int
    rule: str
    message: str
    severity: str
    confidence: str
    adversarial_input: str


@dataclass
class Node:
    kind: str
    start: int
    end: int
    chars: frozenset[str] = frozenset()
    children: list[Node] = field(default_factory=list)
    alternatives: list[list[Node]] = field(default_factory=list)
    repeated: bool = False


class PatternSyntaxError(ValueError):
    def __init__(self, message: str, offset: int) -> None:
        super().__init__(message)
        self.offset = offset


class PatternParser:
    """Parse only constructs needed for conservative risk rules, under hard bounds."""

    def __init__(self, pattern: str, max_chars: int = 4096, max_depth: int = 128) -> None:
        self.pattern = pattern
        self.max_chars = max_chars
        self.max_depth = max_depth
        self.index = 0

    def parse(self) -> list[Node]:
        if len(self.pattern) > self.max_chars:
            raise PatternSyntaxError(f"pattern exceeds analysis limit of {self.max_chars} characters", self.max_chars)
        nodes, branches = self._sequence(0, None)
        if branches:
            nodes = [Node("group", 0, len(self.pattern), children=nodes, alternatives=branches)]
        if self.index < len(self.pattern):
            raise PatternSyntaxError("unexpected closing parenthesis", self.index)
        return nodes

    def _sequence(self, depth: int, stop: str | None) -> tuple[list[Node], list[list[Node]]]:
        if depth > self.max_depth:
            raise PatternSyntaxError(f"group nesting exceeds limit of {self.max_depth}", self.index)
        nodes: list[Node] = []
        alternatives: list[list[Node]] = []
        while self.index < len(self.pattern):
            char = self.pattern[self.index]
            if char == ")":
                if stop is None:
                    raise PatternSyntaxError("unexpected closing parenthesis", self.index)
                break
            if char == stop:
                break
            if char == "|":
                alternatives.append(nodes)
                nodes = []
                self.index += 1
                continue
            node = self._atom(depth)
            if self.index < len(self.pattern) and self.pattern[self.index] in "*+?{":
                self._quantifier()
                node.repeated = True
                node.end = self.index
            nodes.append(node)
        return nodes, alternatives

    def _atom(self, depth: int) -> Node:
        start = self.index
        char = self.pattern[self.index]
        if char == "\\":
            self.index += 1
            if self.index == len(self.pattern):
                raise PatternSyntaxError("trailing escape", start)
            escaped = self.pattern[self.index]
            self.index += 1
            sets = {"d": frozenset("0123456789"), "w": frozenset("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_"), "s": frozenset(" \t\r\n\f\v")}
            kind = "class" if escaped in "dws" else "literal"
            return Node(kind, start, self.index, sets.get(escaped.lower(), frozenset()))
        if char == "[":
            self.index += 1
            negated = self.index < len(self.pattern) and self.pattern[self.index] == "^"
            if negated:
                self.index += 1
            members: set[str] = set()
            if self.index < len(self.pattern) and self.pattern[self.index] == "]":
                members.add("]")
                self.index += 1
            while self.index < len(self.pattern) and self.pattern[self.index] != "]":
                if self.pattern[self.index] == "\\":
                    self.index += 1
                    if self.index >= len(self.pattern):
                        raise PatternSyntaxError("trailing escape in character class", self.index - 1)
                members.add(self.pattern[self.index])
                self.index += 1
            if self.index == len(self.pattern):
                raise PatternSyntaxError("unterminated character class", start)
            self.index += 1
            return Node("wildcard" if negated else "class", start, self.index, frozenset() if negated else frozenset(members))
        if char == "(":
            self.index += 1
            if self.pattern.startswith("?", self.index) and not self.pattern.startswith(("?:", "?P<"), self.index):
                raise PatternSyntaxError("lookarounds, inline flags, and special groups are unsupported", start)
            if self.pattern.startswith("?P<", self.index):
                close = self.pattern.find(">", self.index + 4)
                if close < 0:
                    raise PatternSyntaxError("unterminated group name", start)
                self.index = close + 1
            elif self.pattern.startswith("?:", self.index):
                self.index += 2
            children, branches = self._sequence(depth + 1, ")")
            if self.index >= len(self.pattern) or self.pattern[self.index] != ")":
                raise PatternSyntaxError("unterminated group", start)
            self.index += 1
            return Node("group", start, self.index, children=children, alternatives=[*branches, children] if branches else [])
        if char in ")]}":
            raise PatternSyntaxError(f"unexpected {char!r}", start)
        self.index += 1
        if char in ".^$":
            return Node("wildcard" if char == "." else "assertion", start, self.index)
        if char in "*+?{":
            raise PatternSyntaxError("quantifier has no preceding atom", start)
        return Node("literal", start, self.index, frozenset((char,)))

    def _quantifier(self) -> None:
        start = self.index
        char = self.pattern[self.index]
        self.index += 1
        if char == "{":
            close = self.pattern.find("}", self.index)
            if close < 0:
                raise PatternSyntaxError("unterminated counted repetition", start)
            body = self.pattern[self.index:close]
            if not body or not all(part.isdigit() for part in body.split(",") if part) or body.count(",") > 1:
                raise PatternSyntaxError("invalid counted repetition", start)
            self.index = close + 1
        if self.index < len(self.pattern) and self.pattern[self.index] in "?+":
            self.index += 1


def _walk(nodes: list[Node]):
    for node in nodes:
        yield node
        yield from _walk(node.children)
        for branch in node.alternatives:
            yield from _walk(branch)


def _first_chars(nodes: list[Node]) -> frozenset[str] | None:
    for node in nodes:
        if node.kind in {"literal", "class"}:
            return node.chars
        if node.kind in {"wildcard", "group"}:
            return None
        if node.kind != "assertion":
            return None
    return frozenset()


def analyze_pattern(pattern: str, max_chars: int = 4096, max_depth: int = 128) -> list[PatternRisk]:
    """Return structural risk observations. Unsupported syntax raises PatternSyntaxError."""
    tree = PatternParser(pattern, max_chars, max_depth).parse()
    risks: list[PatternRisk] = []
    for node in _walk(tree):
        repeated_children = [child for child in _walk(node.children) if child.repeated]
        if node.kind == "group" and node.repeated and repeated_children:
            risks.append(PatternRisk(node.start, node.end, "nested-repetition", "A repeated group contains another repetition, creating many ways to partition the same input.", "high", "structural", "A long run of the repeated character followed by a character that makes the final match fail."))
        if node.kind == "group" and len(node.alternatives):
            branches = node.alternatives
            starts = [_first_chars(branch) for branch in branches]
            overlap = any(a and b and a & b for i, a in enumerate(starts) for b in starts[i + 1:])
            if overlap and node.repeated:
                risks.append(PatternRisk(node.start, node.end, "overlapping-alternatives", "Repeated alternatives can begin with the same character and force backtracking across competing branches.", "high", "heuristic", "Repeat a character shared by alternatives, then append a character that prevents the next match."))
        if node.kind == "wildcard" and node.repeated:
            risks.append(PatternRisk(node.start, node.end, "repeated-wildcard", "A repeated wildcard can scan and backtrack over a long suffix.", "medium", "heuristic", "A long near-match that omits a required trailing literal."))
    unique = {(risk.start, risk.end, risk.rule): risk for risk in risks}
    return sorted(unique.values(), key=lambda item: (item.start, item.end, item.rule))
