"""AST-only public API extraction and compatibility classification."""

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
    default: str | None = None
    export_evidence: str = "implicit"
    origin: str | None = None


@dataclass
class Snapshot:
    symbols: dict[str, Symbol]
    errors: list[ParseError]


def _expr(node: ast.AST | None) -> str | None:
    """Return a stable, location-free representation of an expression."""
    return ast.dump(node, annotate_fields=True, include_attributes=False) if node else None


def _signature(node: ast.FunctionDef | ast.AsyncFunctionDef) -> dict[str, Any]:
    args = node.args
    positional = [*args.posonlyargs, *args.args]
    defaults = [None] * (len(positional) - len(args.defaults)) + [_expr(d) for d in args.defaults]
    params: list[dict[str, Any]] = []
    for index, (arg, default) in enumerate(zip(positional, defaults)):
        params.append(
            {
                "name": arg.arg,
                "kind": "positional_only"
                if index < len(args.posonlyargs)
                else "positional_or_keyword",
                "annotation": _expr(arg.annotation),
                "default": default,
            }
        )
    if args.vararg:
        params.append(
            {
                "name": args.vararg.arg,
                "kind": "var_positional",
                "annotation": _expr(args.vararg.annotation),
                "default": None,
            }
        )
    for arg, default in zip(args.kwonlyargs, args.kw_defaults):
        params.append(
            {
                "name": arg.arg,
                "kind": "keyword_only",
                "annotation": _expr(arg.annotation),
                "default": _expr(default),
            }
        )
    if args.kwarg:
        params.append(
            {
                "name": args.kwarg.arg,
                "kind": "var_keyword",
                "annotation": _expr(args.kwarg.annotation),
                "default": None,
            }
        )
    return {
        "parameters": params,
        "returns": _expr(node.returns),
        "async": isinstance(node, ast.AsyncFunctionDef),
    }


def _target_names(target: ast.expr) -> list[str]:
    if isinstance(target, ast.Name):
        return [target.id]
    if isinstance(target, (ast.Tuple, ast.List)):
        return [name for item in target.elts for name in _target_names(item)]
    return []


class _ModuleExtractor(ast.NodeVisitor):
    def __init__(self, module: str, path: str):
        self.module, self.path = module, path
        self.is_package = path.endswith("__init__.py")
        self.symbols: dict[str, Symbol] = {}
        self.imports: dict[str, tuple[str, int]] = {}
        self.all_names: list[str] | None = None

    def visit_Assign(self, node: ast.Assign) -> None:
        names = [name for target in node.targets for name in _target_names(target)]
        if "__all__" in names and isinstance(node.value, (ast.List, ast.Tuple)):
            self.all_names = [
                e.value
                for e in node.value.elts
                if isinstance(e, ast.Constant) and isinstance(e.value, str)
            ]
        for name in names:
            if name == "__all__" or name.startswith("_"):
                continue
            self.symbols[name] = Symbol(
                name, "variable", self.module, self.path, node.lineno, default=_expr(node.value)
            )

    def visit_AnnAssign(self, node: ast.AnnAssign) -> None:
        for name in _target_names(node.target):
            if not name.startswith("_"):
                self.symbols[name] = Symbol(
                    name,
                    "variable",
                    self.module,
                    self.path,
                    node.lineno,
                    annotation=_expr(node.annotation),
                    default=_expr(node.value),
                )

    def visit_AugAssign(self, node: ast.AugAssign) -> None:
        if isinstance(node.target, ast.Name) and node.target.id == "__all__":
            if isinstance(node.op, ast.Add) and isinstance(node.value, (ast.List, ast.Tuple)):
                additions = [
                    item.value
                    for item in node.value.elts
                    if isinstance(item, ast.Constant) and isinstance(item.value, str)
                ]
                self.all_names = [*(self.all_names or []), *additions]
            return
        for name in _target_names(node.target):
            if not name.startswith("_"):
                self.symbols[name] = Symbol(
                    name, "variable", self.module, self.path, node.lineno, default=_expr(node.value)
                )

    def visit_ImportFrom(self, node: ast.ImportFrom) -> None:
        for alias in node.names:
            if alias.name == "*":
                continue
            local = alias.asname or alias.name
            self.imports[local] = (
                _resolve_import(self.module, node.level, node.module, alias.name, self.is_package),
                node.lineno,
            )

    def visit_Import(self, node: ast.Import) -> None:
        for alias in node.names:
            local = alias.asname or alias.name.split(".")[0]
            origin = alias.name if alias.asname else alias.name.split(".")[0]
            self.imports[local] = (origin, node.lineno)

    def visit_FunctionDef(self, node: ast.FunctionDef | ast.AsyncFunctionDef) -> None:
        if not node.name.startswith("_"):
            self.symbols[node.name] = Symbol(
                node.name,
                "function",
                self.module,
                self.path,
                node.lineno,
                _signature(node),
                [_expr(d) or "" for d in node.decorator_list],
            )

    visit_AsyncFunctionDef = visit_FunctionDef

    def visit_ClassDef(self, node: ast.ClassDef) -> None:
        if not node.name.startswith("_"):
            self.symbols[node.name] = Symbol(
                node.name,
                "class",
                self.module,
                self.path,
                node.lineno,
                decorators=[_expr(d) or "" for d in node.decorator_list],
            )
            for member in node.body:
                if isinstance(
                    member, (ast.FunctionDef, ast.AsyncFunctionDef)
                ) and not member.name.startswith("_"):
                    name = f"{node.name}.{member.name}"
                    self.symbols[name] = Symbol(
                        name,
                        "method",
                        self.module,
                        self.path,
                        member.lineno,
                        _signature(member),
                        [_expr(d) or "" for d in member.decorator_list],
                    )
                elif isinstance(member, ast.AnnAssign):
                    for attribute in _target_names(member.target):
                        if not attribute.startswith("_"):
                            name = f"{node.name}.{attribute}"
                            self.symbols[name] = Symbol(
                                name,
                                "attribute",
                                self.module,
                                self.path,
                                member.lineno,
                                annotation=_expr(member.annotation),
                                default=_expr(member.value),
                            )
                elif isinstance(member, ast.Assign):
                    for target in member.targets:
                        for attribute in _target_names(target):
                            if not attribute.startswith("_"):
                                name = f"{node.name}.{attribute}"
                                self.symbols[name] = Symbol(
                                    name,
                                    "attribute",
                                    self.module,
                                    self.path,
                                    member.lineno,
                                    default=_expr(member.value),
                                )
        # Class members are handled explicitly. Avoid treating method-local declarations as module API.


def _module_name(root: Path, path: Path) -> str:
    relative = path.relative_to(root).with_suffix("")
    parts = list(relative.parts)
    if parts[-1] == "__init__":
        parts.pop()
    return ".".join(parts)


def _resolve_import(
    module: str, level: int, imported_module: str | None, name: str, is_package: bool = False
) -> str:
    """Resolve an ImportFrom target using Python's package-relative import rules."""
    if level:
        package = module.split(".") if is_package else module.split(".")[:-1]
        anchor = package[: len(package) - level + 1]
        parts = [*anchor, *(imported_module.split(".") if imported_module else [])]
    else:
        parts = imported_module.split(".") if imported_module else []
    if name:
        parts.append(name)
    return ".".join(parts)


def _is_overload(node: ast.FunctionDef | ast.AsyncFunctionDef) -> bool:
    return any(
        isinstance(item, ast.Name)
        and item.id == "overload"
        or isinstance(item, ast.Attribute)
        and item.attr == "overload"
        for item in node.decorator_list
    )


def extract(root: str | Path) -> Snapshot:
    root_path = Path(root).resolve()
    if not root_path.is_dir():
        raise NotADirectoryError(str(root_path))
    symbols: dict[str, Symbol] = {}
    errors: list[ParseError] = []
    files = sorted(root_path.rglob("*.py"))
    parsed: dict[str, tuple[ast.Module, str]] = {}
    for path in files:
        if any(
            part.startswith(".") or part == "__pycache__"
            for part in path.relative_to(root_path).parts
        ):
            continue
        rel = path.relative_to(root_path).as_posix()
        try:
            tree = ast.parse(path.read_text(encoding="utf-8"), filename=rel)
        except (SyntaxError, UnicodeDecodeError) as error:
            errors.append(
                ParseError(
                    rel,
                    getattr(error, "lineno", 1) or 1,
                    getattr(error, "offset", 0) or 0,
                    str(error).splitlines()[0],
                )
            )
            continue
        module = _module_name(root_path, path)
        parsed[module] = (tree, rel)
    for path in files:
        if any(
            part.startswith(".") or part == "__pycache__"
            for part in path.relative_to(root_path).parts
        ):
            continue
        rel = path.relative_to(root_path).as_posix()
        module = _module_name(root_path, path)
        if module not in parsed:
            continue
        tree, rel = parsed[module]
        extractor = _ModuleExtractor(module, rel)
        extractor.visit(tree)
        overloads: dict[str, list[dict[str, Any]]] = {}
        for item in tree.body:
            if isinstance(item, (ast.FunctionDef, ast.AsyncFunctionDef)) and _is_overload(item):
                overloads.setdefault(item.name, []).append(_signature(item))
        for name, signatures in overloads.items():
            if name in extractor.symbols:
                extractor.symbols[name].signature = {"overloads": signatures}
        selected = (
            set(extractor.all_names)
            if extractor.all_names is not None
            else {name for name in extractor.symbols if "." not in name}
        )
        for name, symbol in extractor.symbols.items():
            if name.split(".")[0] not in selected:
                continue
            symbol.export_evidence = "__all__" if extractor.all_names is not None else "implicit"
            key = f"{module}.{name}" if module else name
            symbols[key] = symbol
        for name, (origin, line) in extractor.imports.items():
            if origin == "*":
                continue
            if name.startswith("_") or (extractor.all_names is not None and name not in selected):
                continue
            key = f"{module}.{name}" if module else name
            symbols[key] = Symbol(
                name,
                "re-export",
                module,
                rel,
                line,
                export_evidence="__all__" if extractor.all_names is not None else "explicit import",
                origin=origin,
            )
        for node in tree.body:
            if not isinstance(node, ast.ImportFrom) or not any(
                alias.name == "*" for alias in node.names
            ):
                continue
            target_module = _resolve_import(
                module, node.level, node.module, "", path.name == "__init__.py"
            )
            target = parsed.get(target_module)
            if target is None:
                continue
            target_tree, target_path = target
            target_extractor = _ModuleExtractor(target_module, target_path)
            target_extractor.visit(target_tree)
            target_names = (
                target_extractor.all_names
                if target_extractor.all_names is not None
                else [name for name in target_extractor.symbols if "." not in name]
            )
            for name in target_names:
                if name.startswith("_") or name not in target_extractor.symbols:
                    continue
                key = f"{module}.{name}" if module else name
                symbols[key] = Symbol(
                    name,
                    "re-export",
                    module,
                    rel,
                    node.lineno,
                    export_evidence="explicit import",
                    origin=f"{target_module}.{name}".strip("."),
                )
    for symbol in symbols.values():
        if symbol.kind != "re-export" or symbol.origin not in symbols:
            continue
        target = symbols[symbol.origin]
        visited = {id(symbol)}
        while target.kind == "re-export" and target.origin in symbols and id(target) not in visited:
            visited.add(id(target))
            target = symbols[target.origin]
        symbol.signature = target.signature
        symbol.decorators = list(target.decorators)
        symbol.annotation = target.annotation
        symbol.default = target.default
    return Snapshot(symbols, errors)


def _compare_signatures(old: dict[str, Any], new: dict[str, Any]) -> list[tuple[str, str]]:
    changes: list[tuple[str, str]] = []
    old_overloads = old.get("overloads", [old])
    new_overloads = new.get("overloads", [new])
    # Pair overloads by parameter kinds and arity, then compare each public call shape.
    unmatched = list(new_overloads)
    pairs: list[tuple[dict[str, Any], dict[str, Any]]] = []
    for old_sig in old_overloads:
        old_shape = [(p["kind"], p["name"]) for p in old_sig["parameters"]]
        match = next(
            (
                candidate
                for candidate in unmatched
                if [(p["kind"], p["name"]) for p in candidate["parameters"]] == old_shape
            ),
            None,
        )
        if match is None and unmatched:
            match = unmatched[0]
        if match is not None:
            unmatched.remove(match)
            pairs.append((old_sig, match))
        else:
            changes.append(("overload_removed", "a public overload was removed"))
    if len(new_overloads) > len(old_overloads):
        changes.append(("overload_added", "a public overload was added"))
    for old_sig, new_sig in pairs:
        before = {p["name"]: p for p in old_sig["parameters"]}
        after = {p["name"]: p for p in new_sig["parameters"]}
        old_params = old_sig["parameters"]
        new_params = new_sig["parameters"]
        renamed: dict[str, str] = {}
        for name, param in before.items():
            if name not in after:
                position = next(
                    i for i, candidate in enumerate(old_params) if candidate["name"] == name
                )
                replacement = (
                    new_params[position]
                    if position < len(new_params) and new_params[position]["name"] not in before
                    else None
                )
                category = "parameter_renamed" if replacement else "parameter_removed"
                message = (
                    f"parameter {name} renamed to {replacement['name']}"
                    if replacement
                    else f"parameter {name} removed"
                )
                changes.append((category, message))
                if replacement:
                    renamed[name] = replacement["name"]
                    after[replacement["name"]] = replacement
            resulting_param = after.get(name) or after.get(renamed.get(name, ""))
            if resulting_param:
                if param["kind"] != resulting_param["kind"]:
                    changes.append(("parameter_kind_changed", f"parameter {name} changed kind"))
                elif param["default"] is None and resulting_param["default"] is not None:
                    changes.append(("parameter_made_optional", f"parameter {name} is now optional"))
                elif param["default"] is not None and resulting_param["default"] is None:
                    changes.append(("parameter_made_required", f"parameter {name} is now required"))
        for name, param in after.items():
            if (
                name not in before
                and name not in renamed.values()
                and param["default"] is None
                and param["kind"] not in {"var_positional", "var_keyword"}
            ):
                changes.append(("new_required_parameter", f"new required parameter {name}"))
    return changes


def _classify(old: Symbol, new: Symbol) -> list[dict[str, Any]]:
    changes: list[dict[str, Any]] = []
    base = {"symbol": "", "before": asdict(old), "after": asdict(new)}
    if old.kind != new.kind:
        changes.append(
            {
                **base,
                "category": "kind_changed",
                "breaking": True,
                "message": f"kind changed from {old.kind} to {new.kind}",
            }
        )
    if old.kind == "re-export" and new.kind == "re-export" and old.origin != new.origin:
        changes.append(
            {
                **base,
                "category": "reexport_changed",
                "breaking": True,
                "message": "re-export target changed",
            }
        )
    if old.signature is not None and new.signature is not None:
        for category, message in _compare_signatures(old.signature, new.signature):
            changes.append(
                {
                    **base,
                    "category": category,
                    "breaking": category not in {"overload_added", "parameter_made_optional"},
                    "message": message,
                }
            )
    if old.annotation != new.annotation and (
        old.annotation is not None or new.annotation is not None
    ):
        changes.append(
            {
                **base,
                "category": "annotation_changed",
                "breaking": True,
                "message": "public annotation changed",
            }
        )
    if (
        old.default != new.default
        and old.kind in {"variable", "attribute", "class"}
        and (old.default is not None or new.default is not None)
    ):
        changes.append(
            {
                **base,
                "category": "value_changed",
                "breaking": False,
                "message": "public value expression changed",
            }
        )
    if old.decorators != new.decorators:
        changes.append(
            {
                **base,
                "category": "decorators_changed",
                "breaking": False,
                "message": "public decorators changed",
            }
        )
    return changes


def analyze_roots(before_root: str | Path, after_root: str | Path) -> dict[str, Any]:
    before, after = extract(before_root), extract(after_root)
    findings: list[dict[str, Any]] = []
    for key in sorted(before.symbols.keys() - after.symbols.keys()):
        symbol = before.symbols[key]
        findings.append(
            {
                "symbol": key,
                "category": "symbol_removed",
                "breaking": True,
                "message": f"public symbol {key} was removed",
                "before": asdict(symbol),
                "after": None,
            }
        )
    for key in sorted(after.symbols.keys() - before.symbols.keys()):
        symbol = after.symbols[key]
        findings.append(
            {
                "symbol": key,
                "category": "symbol_added",
                "breaking": False,
                "message": f"public symbol {key} was added",
                "before": None,
                "after": asdict(symbol),
            }
        )
    for key in sorted(before.symbols.keys() & after.symbols.keys()):
        for finding in _classify(before.symbols[key], after.symbols[key]):
            finding["symbol"] = key
            findings.append(finding)
    findings.sort(key=lambda item: (item["symbol"], item["category"], item["message"]))
    return {
        "schema_version": 1,
        "findings": findings,
        "parse_errors": {
            "before": [asdict(e) for e in before.errors],
            "after": [asdict(e) for e in after.errors],
        },
        "symbols": {
            "before": {k: asdict(v) for k, v in sorted(before.symbols.items())},
            "after": {k: asdict(v) for k, v in sorted(after.symbols.items())},
        },
    }
