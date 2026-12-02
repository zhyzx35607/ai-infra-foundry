"""Canonical rendering and conservative subtype checks for annotation ASTs."""

from __future__ import annotations

import ast


def normalize_type(node: ast.expr | None) -> str | None:
    if node is None:
        return None
    if isinstance(node, ast.Constant):
        if isinstance(node.value, str):
            try:
                return normalize_type(ast.parse(node.value, mode="eval").body)
            except SyntaxError:
                return repr(node.value)
        if node.value is None:
            return "None"
        return repr(node.value)
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        base = normalize_type(node.value)
        return f"{base}.{node.attr}"
    if isinstance(node, ast.Subscript):
        base = normalize_type(node.value)
        return f"{base}[{normalize_type(node.slice)}]"
    if isinstance(node, ast.Tuple):
        return ", ".join(normalize_type(item) or "?" for item in node.elts)
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.BitOr):
        parts = sorted({normalize_type(node.left) or "?", normalize_type(node.right) or "?"})
        return " | ".join(parts)
    if isinstance(node, ast.Constant):
        return repr(node.value)
    if isinstance(node, ast.Call):
        function = normalize_type(node.func)
        args = [normalize_type(arg) or "?" for arg in node.args]
        args.extend(f"{keyword.arg}={normalize_type(keyword.value)}" for keyword in node.keywords)
        return f"{function}[{', '.join(args)}]"
    if isinstance(node, ast.List):
        return "[" + ", ".join(normalize_type(item) or "?" for item in node.elts) + "]"
    if isinstance(node, ast.Starred):
        return "*" + (normalize_type(node.value) or "?")
    return ast.unparse(node)


def union_members(annotation: str | None) -> set[str]:
    if not annotation:
        return set()
    return {part.strip() for part in annotation.split(" | ")}


def is_subtype(candidate: str | None, expected: str | None) -> bool | None:
    """Return whether candidate is a subtype, or None when unknown."""
    if candidate == expected:
        return True
    if candidate is None or expected is None:
        return None
    cand, exp = union_members(candidate), union_members(expected)
    if len(cand) > 1 or len(exp) > 1:
        return cand.issubset(exp)
    primitive_parents = {"bool": "int", "int": "float"}
    current = next(iter(cand))
    while current in primitive_parents:
        current = primitive_parents[current]
        if current == next(iter(exp)):
            return True
    if current == next(iter(exp)):
        return True
    return None
