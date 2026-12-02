"""AST-only API extraction and compatibility classification."""

from __future__ import annotations

import ast
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any


@dataclass
class ParseError:
    path: str
    line: int
    column: int
    message: str


@dataclass
class Symbol:
    name: str
    kind: str
    module: str
    path: str
    line: int
    signature: dict[str, Any] | None = None
    decorators: list[str] = field(default_factory=list)
    annotation: str | None = None
    export_evidence: str = "implicit"
    origin: str | None = None


@dataclass
class Snapshot:
    symbols: dict[str, Symbol]
    errors: list[ParseError]


def _expr(node: ast.AST | None) -> str | None:
    return ast.dump(node, annotate_fields=True, include_attributes=False) if node else None


def _signature(node: ast.FunctionDef | ast.AsyncFunctionDef) -> dict[str, Any]:
    args = node.args
    positional = [*args.posonlyargs, *args.args]
    defaults = [None] * (len(positional) - len(args.defaults)) + [_expr(d) for d in args.defaults]
    params: list[dict[str, Any]] = []
    for index, (arg, default) in enumerate(zip(positional, defaults)):
        params.append({"name": arg.arg, "kind": "positional_only" if index < len(args.posonlyargs) else "positional_or_keyword",
                       "annotation": _expr(arg.annotation), "default": default})
    if args.vararg:
        params.append({"name": args.vararg.arg, "kind": "var_positional", "annotation": _expr(args.vararg.annotation), "default": None})
    for arg, default in zip(args.kwonlyargs, args.kw_defaults):
        params.append({"name": arg.arg, "kind": "keyword_only", "annotation": _expr(arg.annotation), "default": _expr(default)})
    if args.kwarg:
        params.append({"name": args.kwarg.arg, "kind": "var_keyword", "annotation": _expr(args.kwarg.annotation), "default": None})
    return {"parameters": params, "returns": _expr(node.returns), "async": isinstance(node, ast.AsyncFunctionDef)}


class _ModuleExtractor(ast.NodeVisitor):
    def __init__(self, module: str, path: str):
        self.module, self.path = module, path
        self.symbols: dict[str, Symbol] = {}
        self.imports: dict[str, str] = {}
        self.all_names: set[str] | None = None

    def visit_Assign(self, node: ast.Assign) -> None:
        if any(isinstance(t, ast.Name) and t.id == "__all__" for t in node.targets) and isinstance(node.value, (ast.List, ast.Tuple)):
            self.all_names = {e.value for e in node.value.elts if isinstance(e, ast.Constant) and isinstance(e.value, str)}
        self.generic_visit(node)

    def visit_ImportFrom(self, node: ast.ImportFrom) -> None:
        prefix = "." * node.level + (node.module or "")
        for alias in node.names:
            if alias.name == "*":
                continue
            local = alias.asname or alias.name
            self.imports[local] = f"{prefix}.{alias.name}".strip(".")

    def visit_Import(self, node: ast.Import) -> None:
        for alias in node.names:
            local = alias.asname or alias.name.split(".")[0]
            self.imports[local] = alias.name

    def visit_FunctionDef(self, node: ast.FunctionDef | ast.AsyncFunctionDef) -> None:
        if not node.name.startswith("_"):
            self.symbols[node.name] = Symbol(node.name, "function", self.module, self.path, node.lineno,
                _signature(node), [_expr(d) or "" for d in node.decorator_list], export_evidence="implicit")

    visit_AsyncFunctionDef = visit_FunctionDef

    def visit_ClassDef(self, node: ast.ClassDef) -> None:
        if not node.name.startswith("_"):
            self.symbols[node.name] = Symbol(node.name, "class", self.module, self.path, node.lineno,
                decorators=[_expr(d) or "" for d in node.decorator_list])
        for member in node.body:
            if isinstance(member, (ast.FunctionDef, ast.AsyncFunctionDef)) and not member.name.startswith("_"):
                name = f"{node.name}.{member.name}"
                self.symbols[name] = Symbol(name, "method", self.module, self.path, member.lineno,
                    _signature(member), [_expr(d) or "" for d in member.decorator_list])

    def visit_AnnAssign(self, node: ast.AnnAssign) -> None:
        if isinstance(node.target, ast.Name) and not node.target.id.startswith("_"):
            self.symbols[node.target.id] = Symbol(node.target.id, "variable", self.module, self.path, node.lineno,
                annotation=_expr(node.annotation))


def _module_name(root: Path, path: Path) -> str:
    relative = path.relative_to(root).with_suffix("")
    parts = list(relative.parts)
    if parts[-1] == "__init__":
        parts.pop()
    return ".".join(parts)


def extract(root: str | Path) -> Snapshot:
    root_path = Path(root).resolve()
    symbols: dict[str, Symbol] = {}
    errors: list[ParseError] = []
    for path in sorted(root_path.rglob("*.py")):
        if any(part.startswith(".") or part == "__pycache__" for part in path.relative_to(root_path).parts):
            continue
        rel = path.relative_to(root_path).as_posix()
        try:
            tree = ast.parse(path.read_text(encoding="utf-8"), filename=rel)
        except (SyntaxError, UnicodeDecodeError) as error:
            errors.append(ParseError(rel, getattr(error, "lineno", 1) or 1,
                                     getattr(error, "offset", 0) or 0, str(error).splitlines()[0]))
            continue
        module = _module_name(root_path, path)
        extractor = _ModuleExtractor(module, rel)
        extractor.visit(tree)
        overload_symbols: dict[str, list[dict[str, Any]]] = {}
        for item in tree.body:
            if (
                isinstance(item, (ast.FunctionDef, ast.AsyncFunctionDef))
                and not item.name.startswith("_")
                and any(_expr(decorator) == "Name(id='overload', ctx=Load())" for decorator in item.decorator_list)
            ):
                overload_symbols.setdefault(item.name, []).append(_signature(item))
        for name, signatures in overload_symbols.items():
            if name in extractor.symbols:
                extractor.symbols[name].signature = {"overloads": signatures}
        selected = extractor.all_names if extractor.all_names is not None else {
            name for name in extractor.symbols if "." not in name
        }
        for name, symbol in extractor.symbols.items():
            if name.split(".")[0] not in selected:
                continue
            symbol.export_evidence = "__all__" if extractor.all_names is not None else "implicit"
            key = f"{module}.{name}" if module else name
            symbols[key] = symbol
        for name, origin in extractor.imports.items():
            if name.startswith("_") or (extractor.all_names is not None and name not in extractor.all_names):
                continue
            key = f"{module}.{name}" if module else name
            symbols[key] = Symbol(name, "re-export", module, rel, 1,
                                  export_evidence="__all__" if extractor.all_names is not None else "explicit import",
                                  origin=origin)
    return Snapshot(symbols, errors)


def _classify(old: Symbol, new: Symbol) -> list[dict[str, Any]]:
    changes: list[dict[str, Any]] = []
    base = {"symbol": "", "before": asdict(old), "after": asdict(new)}
    if old.kind != new.kind:
        changes.append({**base, "category": "kind_changed", "breaking": True, "message": f"kind changed from {old.kind} to {new.kind}"})
    if old.signature is None or new.signature is None:
        if old.kind == "re-export" and new.kind == "re-export" and old.origin != new.origin:
            changes.append({**base, "category": "reexport_changed", "breaking": True, "message": "re-export target changed"})
        return changes
    if "overloads" in old.signature:
        old_signatures = old.signature["overloads"]
        new_signatures = new.signature.get("overloads", [new.signature])
        comparable = old_signatures[0] if old_signatures else None
        replacement = new_signatures[0] if new_signatures else None
        if comparable is None or replacement is None:
            return changes
        old_signature, new_signature = comparable, replacement
    else:
        old_signature, new_signature = old.signature, new.signature
    before = {p["name"]: p for p in old_signature["parameters"]}
    after = {p["name"]: p for p in new_signature["parameters"]}
    for name, param in before.items():
        if name not in after:
            replacement = next((p for p in after.values() if p["kind"] == param["kind"] and p["name"] not in before), None)
            category = "parameter_renamed" if replacement else "parameter_removed"
            changes.append({**base, "category": category, "breaking": True,
                            "message": f"parameter {name} removed" if not replacement else f"parameter {name} renamed to {replacement['name']}"})
        elif param["kind"] != after[name]["kind"]:
            changes.append({**base, "category": "parameter_kind_changed", "breaking": True, "message": f"parameter {name} changed kind"})
    for name, param in after.items():
        if name not in before and param["default"] is None and param["kind"] not in {"var_positional", "var_keyword"}:
            changes.append({**base, "category": "new_required_parameter", "breaking": True, "message": f"new required parameter {name}"})
    return changes


def analyze_roots(before_root: str | Path, after_root: str | Path) -> dict[str, Any]:
    before, after = extract(before_root), extract(after_root)
    findings: list[dict[str, Any]] = []
    for key in sorted(before.symbols.keys() - after.symbols.keys()):
        symbol = before.symbols[key]
        findings.append({"symbol": key, "category": "symbol_removed", "breaking": True,
                         "message": f"public symbol {key} was removed", "before": asdict(symbol), "after": None})
    for key in sorted(before.symbols.keys() & after.symbols.keys()):
        for finding in _classify(before.symbols[key], after.symbols[key]):
            finding["symbol"] = key
            findings.append(finding)
    findings.sort(key=lambda item: (item["symbol"], item["category"]))
    return {"schema_version": 1, "findings": findings,
            "parse_errors": {"before": [asdict(e) for e in before.errors], "after": [asdict(e) for e in after.errors]},
            "symbols": {"before": {k: asdict(v) for k, v in sorted(before.symbols.items())},
                        "after": {k: asdict(v) for k, v in sorted(after.symbols.items())}}}
