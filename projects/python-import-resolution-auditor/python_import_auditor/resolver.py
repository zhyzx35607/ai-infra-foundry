"""Bounded AST import extraction and filesystem resolution."""
from __future__ import annotations

import ast
import os
import sys
from pathlib import Path


def _imports(path: Path) -> tuple[list[tuple[str, int, int, int, tuple[str, ...], str]], str | None]:
    try:
        tree = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
    except (OSError, UnicodeError, SyntaxError) as exc:
        return [], f"{type(exc).__name__}: {exc}"
    refs = []
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            refs.extend((alias.name, node.lineno, node.col_offset, 0, (), "import") for alias in node.names)
        elif isinstance(node, ast.ImportFrom):
            names = tuple(alias.name for alias in node.names)
            refs.append((node.module or "", node.lineno, node.col_offset, node.level, names,
                         "star" if "*" in names else "from"))
    refs.sort(key=lambda ref: (ref[1], ref[2], ref[0], ref[4]))
    return refs, None


def _module_path(root: Path, name: str) -> list[str]:
    parts = name.split(".") if name else []
    if not parts or any(not part.isidentifier() for part in parts):
        return []
    base = root.joinpath(*parts)
    evidence = []
    if base.with_suffix(".py").is_file():
        evidence.append(str(base.with_suffix(".py")))
    init = base / "__init__.py"
    if init.is_file():
        evidence.append(str(init))
    elif base.is_dir():
        evidence.append(str(base) + " (namespace)")
    return evidence


def _relative_name(ref: str, level: int, path: Path, root: Path) -> str | None:
    if level == 0:
        return ref
    try:
        rel = path.parent.relative_to(root)
    except ValueError:
        return None
    package = list(rel.parts)
    if path.name != "__init__.py" and package:
        package.pop()
    ascend = level - 1
    if ascend >= len(package):
        return None
    package = package[:len(package) - ascend]
    return ".".join(package + (ref.split(".") if ref else []))


def analyze(source_roots: list[str], search_roots: list[str] | None = None,
            max_files: int = 10000, max_depth: int = 32) -> dict:
    """Analyze imports against ordered roots with deterministic bounded traversal."""
    if max_files < 1 or max_depth < 0:
        raise ValueError("max_files must be positive and max_depth nonnegative")
    roots = [Path(item).resolve() for item in source_roots]
    if not roots:
        raise ValueError("at least one source root is required")
    search = [Path(item).resolve() for item in (search_roots or [])]
    files = []
    truncated = False
    for root in roots:
        if not root.is_dir():
            continue
        for current, dirs, names in os.walk(root):
            current_path = Path(current)
            depth = len(current_path.relative_to(root).parts)
            dirs[:] = sorted(d for d in dirs if d not in {".git", "__pycache__", ".venv", "venv"})
            if depth >= max_depth:
                dirs[:] = []
            for name in sorted(item for item in names if item.endswith(".py")):
                if len(files) >= max_files:
                    truncated = True
                    break
                files.append((current_path / name, root))
            if truncated:
                break
        if truncated:
            break
    findings = []
    stdlib = set(getattr(sys, "stdlib_module_names", ()))
    for path, root in files:
        refs, error = _imports(path)
        relpath = str(path.relative_to(root))
        if error:
            findings.append({"kind": "syntax_error", "path": relpath, "error": error})
            continue
        for module, line, column, level, names, form in refs:
            resolved = _relative_name(module, level, path, root)
            loc = {"path": relpath, "line": line, "column": column}
            if resolved is None:
                findings.append({"kind": "unresolved", **loc, "import": module, "form": form,
                                 "reason": "relative import escapes package root"})
                continue
            candidates = []
            for rank, search_root in enumerate([root, *search]):
                evidence = _module_path(search_root, resolved)
                if evidence:
                    candidates.append({"root": str(search_root), "precedence": rank,
                                       "evidence": evidence})
            if not candidates:
                findings.append({"kind": "unresolved", **loc, "import": resolved, "form": form})
                continue
            if len(candidates) > 1:
                findings.append({"kind": "ambiguous", **loc, "import": resolved, "form": form,
                                 "candidates": candidates, "selected": candidates[0]})
            top = resolved.split(".", 1)[0]
            if top in stdlib and any(str(root / (top + ".py")) in item
                                     for item in candidates[0]["evidence"]):
                findings.append({"kind": "stdlib_shadow", **loc, "import": top,
                                 "evidence": candidates[0]["evidence"]})
    findings.sort(key=lambda item: (item.get("path", ""), item.get("line", 0), item["kind"],
                                   item.get("import", "")))
    return {"schema": 1, "files_scanned": len(files), "truncated": truncated,
            "findings": findings}
