"""AST-based public API extraction across a Python package tree."""

from __future__ import annotations

import ast
import json
from pathlib import Path

from .model import Location, Parameter, Symbol
from .types import normalize_type


def _module_name(root: Path, file: Path) -> str:
    relative = file.relative_to(root).with_suffix("")
    parts = list(relative.parts)
    if parts[-1] == "__init__":
        parts.pop()
    return ".".join(parts)


def _parameters(node: ast.FunctionDef | ast.AsyncFunctionDef) -> tuple[Parameter, ...]:
    args = node.args
    positional = [*args.posonlyargs, *args.args]
    defaults: list[ast.expr | None] = [None] * (len(positional) - len(args.defaults)) + list(args.defaults)
    result = []
    for arg, default in zip(positional, defaults):
        kind = "posonly" if arg in args.posonlyargs else "positional"
        result.append(Parameter(arg.arg, kind, normalize_type(arg.annotation), ast.unparse(default) if default else None))
    if args.vararg:
        result.append(Parameter(args.vararg.arg, "vararg", normalize_type(args.vararg.annotation), None))
    result.extend(Parameter(arg.arg, "keyword_only", normalize_type(arg.annotation), ast.unparse(default) if default else None) for arg, default in zip(args.kwonlyargs, args.kw_defaults))
    if args.kwarg:
        result.append(Parameter(args.kwarg.arg, "kwarg", normalize_type(args.kwarg.annotation), None))
    return tuple(result)


def extract_package(root: str | Path, exports: dict[str, list[str]] | None = None) -> dict[str, Symbol]:
    root = Path(root).resolve()
    files = sorted(root.rglob("*.py"))
    modules: dict[str, list[ast.stmt]] = {}
    paths: dict[str, Path] = {}
    for file in files:
        module = _module_name(root, file)
        try:
            tree = ast.parse(file.read_text(encoding="utf-8"), filename=str(file))
        except (OSError, SyntaxError):
            continue
        modules[module] = tree.body
        paths[module] = file

    found: dict[str, Symbol] = {}
    pending: list[tuple[str, str, int, str]] = []
    for module, body in modules.items():
        module_dir = module.split(".") if paths[module].name == "__init__.py" else module.split(".")[:-1]
        all_names = next((node.value for node in body if isinstance(node, ast.Assign) and any(isinstance(target, ast.Name) and target.id == "__all__" for target in node.targets)), None)
        declared: set[str] | None = None
        if isinstance(all_names, (ast.List, ast.Tuple, ast.Set)):
            declared = {elt.value for elt in all_names.elts if isinstance(elt, ast.Constant) and isinstance(elt.value, str)}
        if exports is not None:
            declared = None
        for node in body:
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                name = node.name
                if name.startswith("_") and (declared is None or name not in declared):
                    continue
                full_name = f"{module}.{name}" if module else name
                if any(isinstance(d, ast.Name) and d.id == "overload" or isinstance(d, ast.Attribute) and d.attr == "overload" for d in node.decorator_list):
                    old = found.get(full_name)
                    encoded = f"({', '.join(f'{p.name}: {p.annotation}' for p in _parameters(node))}) -> {normalize_type(node.returns) or 'Any'}"
                    found[full_name] = Symbol(full_name, "function", _parameters(node), normalize_type(node.returns), Location(str(paths[module]), node.lineno), (old.overloads if old else ()) + (encoded,))
                else:
                    prior = found.get(full_name)
                    found[full_name] = Symbol(full_name, "function", _parameters(node), normalize_type(node.returns), Location(str(paths[module]), node.lineno), prior.overloads if prior else ())
            elif isinstance(node, ast.ClassDef):
                name = node.name
                if name.startswith("_") and (declared is None or name not in declared):
                    continue
                full_name = f"{module}.{name}" if module else name
                found[full_name] = Symbol(full_name, "class", location=Location(str(paths[module]), node.lineno))
            elif isinstance(node, ast.ImportFrom):
                base = node.module or ""
                if node.level:
                    prefix = module_dir[: max(0, len(module_dir) - node.level + 1)]
                    base = ".".join([*prefix, base]).strip(".")
                for alias in node.names:
                    exposed = alias.asname or alias.name
                    if exposed.startswith("_") and (declared is None or exposed not in declared):
                        continue
                    target = f"{base}.{alias.name}" if base else alias.name
                    pending.append((module, exposed, node.lineno, target))
            elif isinstance(node, ast.Import):
                for alias in node.names:
                    exposed = alias.asname or alias.name.split(".")[0]
                    pending.append((module, exposed, node.lineno, alias.name))
            elif isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name) and isinstance(node.value, (ast.Name, ast.Attribute)):
                exposed = node.targets[0].id
                if not exposed.startswith("_") or (declared is not None and exposed in declared):
                    pending.append((module, exposed, node.lineno, normalize_type(node.value) or ""))
    for _ in range(len(pending) + 1):
        changed = False
        for module, exposed, line, target in pending:
            target_symbol = found.get(target)
            if target_symbol is None and "." not in target:
                target_symbol = found.get(f"{module}.{target}")
            if target_symbol is None:
                continue
            full = f"{module}.{exposed}" if module else exposed
            if full not in found:
                found[full] = Symbol(full, target_symbol.kind, target_symbol.parameters, target_symbol.returns, Location(str(paths[module]), line), target_symbol.overloads, target)
                changed = True
        if not changed:
            break
    if exports is not None:
        found = {name: symbol for name, symbol in found.items() if name.rpartition(".")[0] in exports and name.rpartition(".")[2] in exports[name.rpartition(".")[0]]}
    return found


def load_exports(path: str | Path | None) -> dict[str, list[str]] | None:
    if path is None:
        return None
    data = json.loads(Path(path).read_text(encoding="utf-8"))
    exports = data.get("exports", data)
    if not isinstance(exports, dict) or not all(isinstance(v, list) and all(isinstance(n, str) for n in v) for v in exports.values()):
        raise ValueError("export configuration must map module names to lists of names")
    return exports
