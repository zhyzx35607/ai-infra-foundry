from __future__ import annotations

import ast
import builtins
from dataclasses import dataclass
from pathlib import Path
from typing import Any


@dataclass(frozen=True)
class AnalysisConfig:
    max_files: int = 200
    max_nodes: int = 100_000
    max_call_depth: int = 12


def _name(node: ast.AST | None) -> str | None:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        base = _name(node.value)
        return f"{base}.{node.attr}" if base else node.attr
    if isinstance(node, ast.Tuple):
        return "|".join(filter(None, (_name(x) for x in node.elts)))
    return None


class Analyzer:
    """Indexes source without importing or executing it; returns stable JSON data."""

    def __init__(self, config: AnalysisConfig | None = None):
        self.config = config or AnalysisConfig()

    def analyze(self, paths: list[str | Path]) -> dict[str, Any]:
        files = sorted((Path(p) for p in paths), key=lambda p: str(p))
        if len(files) > self.config.max_files:
            raise ValueError(f"file limit exceeded: {len(files)} > {self.config.max_files}")
        functions: dict[str, dict[str, Any]] = {}
        classes: dict[str, str | None] = {}
        class_bases: dict[str, str | None] = {}
        total = 0
        parsed: list[tuple[str, ast.Module]] = []
        for path in files:
            source = path.read_text(encoding="utf-8")
            tree = ast.parse(source, filename=str(path))
            total += sum(1 for _ in ast.walk(tree))
            if total > self.config.max_nodes:
                raise ValueError(f"AST node limit exceeded: {total} > {self.config.max_nodes}")
            rel = path.as_posix()
            parsed.append((rel, tree))
            for node in ast.walk(tree):
                if isinstance(node, ast.ClassDef):
                    base = _name(node.bases[0]) if node.bases else None
                    classes[node.name] = base
                    class_bases[node.name] = base
                elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    qual = f"{rel}:{node.name}"
                    functions[qual] = {"node": node, "path": rel, "calls": [], "raises": [], "uncertain": False}
        by_name: dict[str, str] = {}
        for qual in functions:
            by_name.setdefault(qual.rsplit(":", 1)[1], qual)

        for qual, info in functions.items():
            info["class_bases"] = class_bases
            node = info["node"]
            def owned_nodes(root: ast.AST):
                for child in ast.iter_child_nodes(root):
                    if isinstance(child, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda, ast.ClassDef)):
                        continue
                    yield child
                    yield from owned_nodes(child)

            for child in owned_nodes(node):
                if isinstance(child, ast.Raise):
                    exc = _name(child.exc) if child.exc else None
                    if isinstance(child.exc, ast.Call):
                        exc = _name(child.exc.func)
                    info["raises"].append({"type": exc or "Unknown", "line": child.lineno, "explicit": True})
                if isinstance(child, ast.Call):
                    callee = _name(child.func)
                    if callee and callee in by_name:
                        info["calls"].append({"target": by_name[callee], "line": child.lineno})
                    elif callee and callee.rsplit(".", 1)[-1] in vars(builtins):
                        leaf = callee.rsplit(".", 1)[-1]
                        if isinstance(getattr(builtins, leaf, None), type) and issubclass(getattr(builtins, leaf), BaseException):
                            info["raises"].append({"type": leaf, "line": child.lineno, "explicit": False})
                    else:
                        info["uncertain"] = True

        summaries: dict[str, dict[str, Any]] = {}
        for qual in sorted(functions):
            summaries[qual] = self._summary(qual, functions, by_name, 0, set())
        diagnostics: list[dict[str, Any]] = []
        for qual in sorted(functions):
            info = functions[qual]
            node = info["node"]
            self._handlers(qual, node, summaries, diagnostics)
        flows = []
        for qual in sorted(functions):
            info = functions[qual]
            calls = sorted(info["calls"], key=lambda x: (x["line"], x["target"]))
            flows.append({"function": qual, "raises": summaries[qual]["raises"], "calls": calls,
                          "uncertain": summaries[qual]["uncertain"]})
        diagnostics.sort(key=lambda d: (d["path"], d["line"], d["code"], d.get("exception", "")))
        return {"schema_version": 1, "limits": {"files": self.config.max_files, "nodes": self.config.max_nodes,
                "call_depth": self.config.max_call_depth}, "flows": flows, "diagnostics": diagnostics}

    def _summary(self, qual: str, functions: dict[str, dict[str, Any]], by_name: dict[str, str], depth: int,
                 active: set[str]) -> dict[str, Any]:
        info = functions[qual]
        raises = list(info["raises"])
        uncertain = bool(info["uncertain"])
        classes = info.get("class_bases", {})
        for item in raises:
            if item["type"] in classes:
                item["type"] = self._exception_root(item["type"], classes)
        if qual in active or depth >= self.config.max_call_depth:
            return {"raises": self._uniq_raises(raises), "uncertain": True}
        active = active | {qual}
        for call in info["calls"]:
            target = call["target"]
            nested = self._summary(target, functions, by_name, depth + 1, active)
            raises.extend({**r, "via": target, "call_line": call["line"]} for r in nested["raises"])
            uncertain |= nested["uncertain"]
        return {"raises": self._uniq_raises(raises), "uncertain": uncertain}

    @staticmethod
    def _exception_root(name: str, classes: dict[str, str | None]) -> str:
        current = name
        seen: set[str] = set()
        while current in classes and current not in seen:
            seen.add(current)
            current = classes[current] or "Exception"
        return name

    @staticmethod
    def _uniq_raises(raises: list[dict[str, Any]]) -> list[dict[str, Any]]:
        unique = {tuple(sorted(r.items())): r for r in raises}
        return sorted(unique.values(), key=lambda r: (r.get("line", 0), r["type"], r.get("via", "")))

    @staticmethod
    def _is_subclass(child: str, parent: str, classes: dict[str, str | None]) -> bool | None:
        if child == parent or parent in ("BaseException", "Exception") and child != "KeyboardInterrupt":
            return True
        builtin_child = getattr(builtins, child, None)
        builtin_parent = getattr(builtins, parent, None)
        if isinstance(builtin_child, type) and isinstance(builtin_parent, type):
            try:
                return issubclass(builtin_child, builtin_parent)
            except TypeError:
                return None
        seen: set[str] = set()
        current: str | None = child
        while current and current not in seen:
            if current == parent:
                return True
            seen.add(current)
            current = classes.get(current)
        if child in classes and parent in classes:
            return False
        return None

    def _handlers(self, qual: str, fn: ast.AST, summaries: dict[str, dict[str, Any]], out: list[dict[str, Any]]) -> None:
        path = qual.rsplit(":", 1)[0]
        classes: dict[str, str | None] = {}
        # Recover local exception bases by scanning the module represented by the analyzed file.
        try:
            module = ast.parse(Path(path).read_text(encoding="utf-8"))
            for candidate in ast.walk(module):
                if isinstance(candidate, ast.ClassDef):
                    classes[candidate.name] = _name(candidate.bases[0]) if candidate.bases else None
        except (OSError, SyntaxError):
            pass
        def visit(node: ast.AST) -> None:
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node is not fn:
                return
            if isinstance(node, ast.Try):
                raised: list[tuple[str, int]] = []
                for stmt in node.body:
                    for child in ast.walk(stmt):
                        if isinstance(child, ast.Raise):
                            exc = _name(child.exc) or "Unknown"
                            if isinstance(child.exc, ast.Call):
                                exc = _name(child.exc.func) or exc
                            raised.append((exc, child.lineno))
                        elif isinstance(child, ast.Call):
                            name = _name(child.func)
                            if name and name.rsplit(".", 1)[-1] in vars(builtins):
                                typ = name.rsplit(".", 1)[-1]
                                if isinstance(getattr(builtins, typ, None), type) and issubclass(getattr(builtins, typ), BaseException):
                                    raised.append((typ, child.lineno))
                            elif name:
                                target = next((key for key in summaries if key.endswith(":" + name.rsplit(".", 1)[-1])), None)
                                if target:
                                    for item in summaries[target]["raises"]:
                                        raised.append((item["type"], child.lineno))
                for handler in node.handlers:
                    caught = _name(handler.type) if handler.type else "BaseException"
                    matches = [(typ, line) for typ, line in raised if self._is_subclass(typ, caught or "", classes) is True]
                    if not matches:
                        out.append({"code": "ineffective_handler", "path": path, "line": handler.lineno,
                                    "handler": caught, "message": "handler has no statically matching raise in its try body"})
                    else:
                        for typ, line in matches:
                            out.append({"code": "handler_match", "path": path, "line": handler.lineno,
                                        "raise_line": line, "exception": typ, "handler": caught})
                for stmt in node.finalbody:
                    visit(stmt)
                return
            for child in ast.iter_child_nodes(node):
                visit(child)
        visit(fn)
