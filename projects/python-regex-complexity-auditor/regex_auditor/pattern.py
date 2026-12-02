"""A bounded parser for the structural features relevant to backtracking risk."""

from __future__ import annotations

from collections.abc import Iterator
from dataclasses import dataclass, field


@dataclass(frozen=True)
class PatternRisk:
    start: int
    end: int
    rule: str
    message: str
    severity: str
    confidence: str


@dataclass
class Node:
    kind: str
    start: int
    end: int
    chars: frozenset[str] = frozenset()
    children: list[Node] = field(default_factory=list)
    repeated: bool = False


class PatternParser:
    """Parse grouping, alternation, character classes, escapes, and quantifiers."""

    def __init__(self, pattern: str, max_chars: int = 4096, max_depth: int = 128) -> None:
        self.pattern = pattern[:max_chars]
        self.index = 0
        self.max_depth = max_depth

    def parse(self) -> tuple[Node, ...]:
        nodes, _ = self._sequence(0, None)
        return tuple(nodes)

    def _sequence(self, depth: int, stop: str | None) -> tuple[list[Node], list[list[Node]]]:
        if depth > self.max_depth:
            return [], []
        sequence: list[Node] = []
        alternatives: list[list[Node]] = []
        while self.index < len(self.pattern):
            char = self.pattern[self.index]
            if char == stop:
                break
            if char == "|":
                alternatives.append(sequence)
                sequence = []
                self.index += 1
                continue
            node = self._atom(depth)
            if node is None:
                continue
            if self.index < len(self.pattern) and self.pattern[self.index] in "*+?{":
                self._quantifier()
                node.repeated = True
                node.end = self.index
            sequence.append(node)
        return sequence, alternatives

    def _atom(self, depth: int) -> Node | None:
        start = self.index
        char = self.pattern[self.index]
        if char == "\\":
            self.index += 1
            if self.index >= len(self.pattern):
                return Node("literal", start, self.index)
            escaped = self.pattern[self.index]
            self.index += 1
            sets = {"d": frozenset("0123456789"), "w": frozenset("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_"), "s": frozenset(" \t\r\n\f\v")}
            return Node("class" if escaped in sets else "literal", start, self.index, sets.get(escaped, frozenset()))
        if char == "[":
            self.index += 1
            negated = self.index < len(self.pattern) and self.pattern[self.index] == "^"
            if negated:
                self.index += 1
            members: set[str] = set()
            while self.index < len(self.pattern) and self.pattern[self.index] != "]":
                if self.pattern[self.index] == "\\" and self.index + 1 < len(self.pattern):
                    self.index += 1
                members.add(self.pattern[self.index])
                self.index += 1
            if self.index < len(self.pattern):
                self.index += 1
            return Node("class", start, self.index, frozenset() if negated else frozenset(members))
        if char == "(":
            self.index += 1
            if self.pattern.startswith("?:", self.index) or self.pattern.startswith("?=", self.index) or self.pattern.startswith("?!", self.index):
                self.index += 2
            elif self.pattern.startswith("?P<", self.index):
                closing = self.pattern.find(">", self.index + 3)
                self.index = len(self.pattern) if closing < 0 else closing + 1
            inner, alternatives = self._sequence(depth + 1, ")")
            children = list(inner)
            for branch in alternatives:
                children.extend(branch)
            if self.index < len(self.pattern) and self.pattern[self.index] == ")":
                self.index += 1
            return Node("group", start, self.index, children=children, repeated=any(child.repeated for child in children))
        self.index += 1
        if char in ".^$":
            return Node("wildcard" if char == "." else "assertion", start, self.index)
        if char in ")]}?*+{":
            return None
        return Node("literal", start, self.index, frozenset((char,)))

    def _quantifier(self) -> None:
        char = self.pattern[self.index]
        self.index += 1
        if char == "{":
            closing = self.pattern.find("}", self.index)
            if closing >= 0:
                self.index = closing + 1
        if self.index < len(self.pattern) and self.pattern[self.index] in "?+":
            self.index += 1


def _all_nodes(nodes: tuple[Node, ...] | list[Node]) -> Iterator[Node]:
    for node in nodes:
        yield node
        yield from _all_nodes(node.children)


def analyze_pattern(pattern: str, max_chars: int = 4096) -> list[PatternRisk]:
    """Return bounded structural risk observations for a regex string."""
    if len(pattern) > max_chars:
        pattern = pattern[:max_chars]
    parser = PatternParser(pattern, max_chars=max_chars)
    tree = parser.parse()
    risks: list[PatternRisk] = []
    for node in _all_nodes(tree):
        if node.kind == "group" and node.repeated:
            if any(child.repeated for child in _all_nodes(node.children)) or any(child.repeated for child in node.children):
                risks.append(PatternRisk(node.start, node.end, "nested-repetition", "A repeated group contains another repetition, allowing many paths to consume the same input.", "high", "structural"))
            elif any(child.kind == "wildcard" for child in node.children):
                risks.append(PatternRisk(node.start, node.end, "repeated-wildcard-group", "A repeated group containing a wildcard can repartition long input across iterations.", "high", "heuristic"))
        if node.kind == "wildcard" and node.repeated:
            risks.append(PatternRisk(node.start, node.end, "repeated-wildcard", "A repeated wildcard may scan and backtrack over an unbounded suffix.", "medium", "heuristic"))
        if node.kind == "group" and node.repeated and any(child.repeated for child in node.children):
            risks.append(PatternRisk(node.start, node.end, "nested-repetition", "A repeated group contains another repetition, allowing many paths to consume the same input.", "high", "structural"))
    # Detect overlapping first characters between alternatives in a group by scanning bounded text.
    for index, char in enumerate(pattern):
        if char != "(":
            continue
        close = _matching_close(pattern, index)
        if close < 0:
            continue
        body = pattern[index + 1:close]
        if body.startswith(("?:", "?=", "?!")):
            body = body[2:]
        branches = body.split("|")
        if len(branches) < 2:
            continue
        firsts = [_first_literal(branch) for branch in branches]
        if any(firsts[i] and firsts[j] and firsts[i] == firsts[j] for i in range(len(firsts)) for j in range(i + 1, len(firsts))):
            risks.append(PatternRisk(index, close + 1, "overlapping-alternatives", "Alternatives share a leading character, creating ambiguous backtracking paths.", "medium", "heuristic"))
    unique = {(r.start, r.end, r.rule): r for r in risks}
    return sorted(unique.values(), key=lambda risk: (risk.start, risk.end, risk.rule))


def _matching_close(pattern: str, opening: int) -> int:
    depth = 0
    escaped = False
    in_class = False
    for index in range(opening, len(pattern)):
        char = pattern[index]
        if escaped:
            escaped = False
        elif char == "\\":
            escaped = True
        elif char == "[":
            in_class = True
        elif char == "]":
            in_class = False
        elif not in_class and char == "(":
            depth += 1
        elif not in_class and char == ")":
            depth -= 1
            if depth == 0:
                return index
    return -1


def _first_literal(branch: str) -> str | None:
    branch = branch.lstrip("^")
    if not branch:
        return None
    if branch.startswith("\\"):
        return branch[1:2] if len(branch) > 1 else None
    if branch[0] in ".[[(":
        return None
    return branch[0]
