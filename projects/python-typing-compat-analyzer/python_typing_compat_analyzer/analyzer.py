"""Structural, conservative compatibility comparison."""

from __future__ import annotations

import ast

from .model import Finding, Snapshot
from .parser import extract


def _type(text: str | None) -> tuple[str, ...] | None:
    if not text:
        return None
    try:
        node = ast.parse(text, mode="eval").body
    except SyntaxError:
        return None
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.BitOr):
        return tuple(sorted(set((_type(ast.unparse(node.left)) or ()) + (_type(ast.unparse(node.right)) or ()))))
    if isinstance(node, ast.Subscript):
        base = ast.unparse(node.value)
        args = node.slice.elts if isinstance(node.slice, ast.Tuple) else [node.slice]
        if base in {"Union", "typing.Union", "Optional", "typing.Optional"}:
            members = tuple(sorted({x for a in args for x in (_type(ast.unparse(a)) or ())}))
            return tuple(sorted(set(members + (("None",) if "Optional" in base else ()))))
        return (f"{base}[{','.join(ast.unparse(a) for a in args)}]",)
    return (ast.unparse(node),)


def _optional(t: tuple[str, ...] | None) -> bool:
    return bool(t and "None" in t)


def _subtype(old: tuple[str, ...] | None, new: tuple[str, ...] | None) -> bool | None:
    if old is None or new is None:
        return None
    if old == new:
        return True
    if set(old).issubset(new):
        return True
    if set(new).issubset(old):
        return False
    return None


def analyze(before: str, after: str, *, include_private: bool = False) -> list[Finding]:
    old: Snapshot = extract(before, include_private=include_private)
    new: Snapshot = extract(after, include_private=include_private)
    findings = list(old.uncertainties) + list(new.uncertainties)
    for name, prior in sorted(old.symbols.items()):
        current = new.symbols.get(name)
        if current is None:
            findings.append(Finding("symbol_removed", "breaking", name, "Public symbol was removed.", source=prior.source))
            continue
        if prior.kind != "function" or current.kind != "function":
            if prior.kind == "alias" and current.kind == "alias" and prior.returns != current.returns:
                findings.append(Finding("alias_changed", "unresolved", name, "Re-export target changed.", prior.returns, current.returns, current.source))
            continue
        for pname, p in prior.parameters.items():
            q = current.parameters.get(pname)
            if q is None:
                findings.append(Finding("parameter_removed", "breaking", name, f"Parameter {pname!r} was removed.", p.annotation, None, p.source))
                continue
            if p.kind != q.kind:
                findings.append(Finding("parameter_kind", "breaking", name, f"Parameter {pname!r} changed kind.", p.kind, q.kind, q.source))
            if p.has_default and not q.has_default:
                findings.append(Finding("default_required", "breaking", name, f"Parameter {pname!r} became required.", "default", "required", q.source))
            ot, nt = _type(p.annotation), _type(q.annotation)
            if p.annotation != q.annotation:
                relation = _subtype(ot, nt)
                if relation is False or (_optional(ot) and not _optional(nt)):
                    findings.append(Finding("parameter_narrowed", "breaking", name, f"Parameter {pname!r} accepts a narrower type.", p.annotation, q.annotation, q.source))
                elif relation is None:
                    findings.append(Finding("annotation_changed", "unresolved", name, f"Parameter {pname!r} annotation change cannot be classified.", p.annotation, q.annotation, q.source))
        for pname, p in current.parameters.items():
            if pname not in prior.parameters and not p.has_default and p.kind not in {"var_positional", "var_keyword"}:
                findings.append(Finding("parameter_added", "breaking", name, f"Required parameter {pname!r} was added.", None, p.annotation, p.source))
        if prior.returns != current.returns:
            relation = _subtype(_type(prior.returns), _type(current.returns))
            if relation is False:
                findings.append(Finding("return_narrowed", "breaking", name, "Return type became narrower.", prior.returns, current.returns, current.annotation_source))
            elif relation is None:
                findings.append(Finding("return_changed", "unresolved", name, "Return annotation change cannot be classified.", prior.returns, current.returns, current.annotation_source))
    for name, current in sorted(new.symbols.items()):
        if name not in old.symbols and current.kind not in {"alias"}:
            continue
    return sorted(findings, key=lambda f: (f.symbol, f.category, f.message))
