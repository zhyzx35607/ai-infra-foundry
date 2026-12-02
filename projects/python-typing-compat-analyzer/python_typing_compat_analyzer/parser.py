"""AST extraction of the importable public surface of a source tree."""

from __future__ import annotations

import ast
from pathlib import Path

from .model import Finding, Parameter, Snapshot, SourceRange, Symbol


def _range(path: Path, node: ast.AST, root: Path) -> SourceRange:
    return SourceRange(
        path.relative_to(root).as_posix(), getattr(node, "lineno", 1),
        getattr(node, "col_offset", 0) + 1, getattr(node, "end_lineno", getattr(node, "lineno", 1)),
        getattr(node, "end_col_offset", 0) + 1,
    )


def _expr(node: ast.expr | None) -> str | None:
    return ast.unparse(node) if node is not None else None


def _is_public(name: str, module: str, exports: set[str] | None) -> bool:
    if exports is not None:
        return name in exports
    return not name.startswith("_") and not module.split(".")[-1].startswith("_")


def _exports(tree: ast.Module) -> set[str] | None:
    for node in tree.body:
        if isinstance(node, ast.Assign) and any(isinstance(t, ast.Name) and t.id == "__all__" for t in node.targets):
            try:
                value = ast.literal_eval(node.value)
                return {x for x in value if isinstance(x, str)} if isinstance(value, (tuple, list, set)) else None
            except (ValueError, TypeError):
                return None
    return None


def extract(root: str | Path, *, include_private: bool = False) -> Snapshot:
    root = Path(root).resolve()
    symbols: dict[str, Symbol] = {}
    uncertain: list[Finding] = []
    for path in sorted(root.rglob("*.py")):
        if any(part in {".git", "__pycache__", ".venv"} for part in path.parts):
            continue
        try:
            tree = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
        except (SyntaxError, UnicodeDecodeError) as exc:
            uncertain.append(Finding("parse_error", "unresolved", path.relative_to(root).as_posix(), str(exc)))
            continue
        rel = path.relative_to(root)
        parts = list(rel.with_suffix("").parts)
        is_package_initializer = parts[-1] == "__init__"
        package_root_initializer = is_package_initializer and len(parts) == 1
        if is_package_initializer:
            parts.pop()
        module = ".".join(parts)
        exports = _exports(tree)
        for node in tree.body:
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
                name = node.name
                if not include_private and not _is_public(name, module, exports):
                    continue
                qname = f"{module}.{name}" if module else name
                if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    args = node.args
                    positional = args.posonlyargs + args.args
                    defaults = [False] * (len(positional) - len(args.defaults)) + [True] * len(args.defaults)
                    params: dict[str, Parameter] = {}
                    for arg, default in zip(positional, defaults):
                        kind = "positional_only" if arg in args.posonlyargs else "positional_or_keyword"
                        params[arg.arg] = Parameter(arg.arg, kind, _expr(arg.annotation), default, _range(path, arg, root))
                    for arg, default in zip(args.kwonlyargs, args.kw_defaults):
                        params[arg.arg] = Parameter(arg.arg, "keyword_only", _expr(arg.annotation), default is not None, _range(path, arg, root))
                    if args.vararg:
                        arg = args.vararg
                        params[arg.arg] = Parameter(arg.arg, "var_positional", _expr(arg.annotation), True, _range(path, arg, root))
                    if args.kwarg:
                        arg = args.kwarg
                        params[arg.arg] = Parameter(arg.arg, "var_keyword", _expr(arg.annotation), True, _range(path, arg, root))
                    sym = Symbol(qname, "function", params, _expr(node.returns), _range(path, node, root), _range(path, node.returns, root) if node.returns else None)
                    symbols[qname] = sym
                    for arg in list(positional) + list(args.kwonlyargs):
                        _dynamic(arg.annotation, qname, path, root, uncertain)
                    _dynamic(node.returns, qname, path, root, uncertain)
                else:
                    symbols[qname] = Symbol(qname, "class", source=_range(path, node, root))
                    for child in node.body:
                        if isinstance(child, (ast.FunctionDef, ast.AsyncFunctionDef)) and (include_private or _is_public(child.name, module, exports)):
                            method_name = f"{qname}.{child.name}"
                            pos = child.args.posonlyargs + child.args.args
                            defaults = [False] * (len(pos) - len(child.args.defaults)) + [True] * len(child.args.defaults)
                            params = {a.arg: Parameter(a.arg, "positional_only" if a in child.args.posonlyargs else "positional_or_keyword", _expr(a.annotation), d, _range(path, a, root)) for a, d in zip(pos, defaults)}
                            for a, d in zip(child.args.kwonlyargs, child.args.kw_defaults):
                                params[a.arg] = Parameter(a.arg, "keyword_only", _expr(a.annotation), d is not None, _range(path, a, root))
                            symbols[method_name] = Symbol(method_name, "function", params, _expr(child.returns), _range(path, child, root), _range(path, child.returns, root) if child.returns else None)
                            _dynamic(child.returns, method_name, path, root, uncertain)
            elif isinstance(node, ast.ImportFrom):
                if node.level == 0:
                    continue
                for alias in node.names:
                    exposed = alias.asname or alias.name
                    if include_private or _is_public(exposed, module, exports):
                        target = ("." * node.level) + (node.module or "") + "." + alias.name
                        public_module = f"{module}.__init__" if is_package_initializer and not package_root_initializer else module
                        qname = f"{public_module}.{exposed}" if public_module else exposed
                        symbols[qname] = Symbol(qname, "alias", returns=target.rstrip("."), source=_range(path, node, root))
            elif isinstance(node, ast.Import):
                for alias in node.names:
                    exposed = alias.asname or alias.name.split(".")[0]
                    if include_private or _is_public(exposed, module, exports):
                        # External imports are dependencies, not declarations owned by this package.
                        continue
            elif isinstance(node, (ast.Assign, ast.AnnAssign)):
                value = node.value
                if value and isinstance(value, ast.Call) and not include_private:
                    named = [t.id for t in node.targets if isinstance(t, ast.Name)] if isinstance(node, ast.Assign) else ([node.target.id] if isinstance(node.target, ast.Name) else [])
                    for name in named:
                        if _is_public(name, module, exports):
                            uncertain.append(Finding("dynamic_export", "unresolved", f"{module}.{name}".strip("."), "Public binding is assigned from a call and cannot be resolved statically.", source=_range(path, node, root)))
    return Snapshot(root, symbols, uncertain)


def _dynamic(node: ast.expr | None, symbol: str, path: Path, root: Path, out: list[Finding]) -> None:
    if node is None:
        return
    allowed = (ast.Name, ast.Attribute, ast.Subscript, ast.Tuple, ast.BinOp, ast.BitOr, ast.Constant, ast.Load)
    for sub in ast.walk(node):
        if not isinstance(sub, allowed):
            out.append(Finding("dynamic_annotation", "unresolved", symbol, f"Annotation contains dynamic expression {ast.unparse(sub)!r}.", source=_range(path, sub, root)))
            break
