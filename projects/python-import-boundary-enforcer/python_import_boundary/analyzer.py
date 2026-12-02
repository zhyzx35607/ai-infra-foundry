"""AST-only Python import discovery, resolution, and architecture analysis."""
from __future__ import annotations

import ast
import itertools
import os
from pathlib import Path
from typing import Any


class AnalysisError(ValueError):
    """Invalid analysis input or configuration."""


def discover(root: str | Path, *, max_files: int = 20_000,
             max_file_bytes: int = 1_000_000) -> tuple[dict[str, list[Path]], list[dict[str, Any]]]:
    """Discover Python modules under root without following symlinks."""
    base = Path(root).resolve()
    if not base.is_dir():
        raise AnalysisError(f"root is not a directory: {root}")
    mapping: dict[str, list[Path]] = {}
    diagnostics: list[dict[str, Any]] = []
    files: list[Path] = []
    for directory, subdirectories, filenames in os.walk(base, followlinks=False):
        subdirectories[:] = sorted(name for name in subdirectories
                                   if not name.startswith(".") and
                                   not (Path(directory) / name).is_symlink())
        for filename in sorted(filenames):
            path = Path(directory) / filename
            if filename.endswith(".py") and not path.is_symlink():
                files.append(path)
                if len(files) > max_files:
                    raise AnalysisError(f"source file limit exceeded: more than {max_files}")
    if len(files) > max_files:
        raise AnalysisError(f"source file limit exceeded: {len(files)} > {max_files}")
    for path in files:
        try:
            if path.stat().st_size > max_file_bytes:
                diagnostics.append({"kind": "source_limit", "path": path.relative_to(base).as_posix(),
                                    "message": f"file exceeds {max_file_bytes} bytes"})
                continue
        except OSError as exc:
            diagnostics.append({"kind": "read_error", "path": path.relative_to(base).as_posix(),
                                "message": str(exc)})
            continue
        parts = list(path.relative_to(base).with_suffix("").parts)
        if parts[-1] == "__init__":
            parts.pop()
        if not parts or any(not part.isidentifier() for part in parts):
            diagnostics.append({"kind": "invalid_module_path", "path": path.relative_to(base).as_posix(),
                                "message": "path cannot be represented as a Python module name"})
            continue
        mapping.setdefault(".".join(parts), []).append(path)
    return mapping, diagnostics


def extract_imports(source: str, *, include_type_checking: bool = False) -> list[dict[str, Any]]:
    """Extract import statements, optionally including TYPE_CHECKING-only bodies."""
    try:
        tree = ast.parse(source)
    except SyntaxError as exc:
        raise AnalysisError(f"syntax error at line {exc.lineno}: {exc.msg}") from exc
    found: list[dict[str, Any]] = []

    def visit(statements: list[ast.stmt], type_only: bool = False) -> None:
        for node in statements:
            if isinstance(node, ast.Import):
                found.extend({"name": alias.name, "level": 0, "line": node.lineno,
                              "type_only": type_only} for alias in node.names)
            elif isinstance(node, ast.ImportFrom):
                aliases = node.names or [ast.alias(name="*", asname=None)]
                found.extend({"name": node.module or "", "level": node.level, "line": node.lineno,
                              "type_only": type_only, "names": [alias.name]} for alias in aliases)
            elif isinstance(node, ast.If) and _is_type_checking(node.test):
                if include_type_checking:
                    visit(node.body, True)
                visit(node.orelse, type_only)
            elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
                visit(node.body, type_only)
            elif isinstance(node, (ast.If, ast.For, ast.AsyncFor, ast.While, ast.With, ast.AsyncWith,
                                   ast.Try, getattr(ast, "TryStar", ast.Try))):
                for field in ("body", "orelse", "finalbody"):
                    child = getattr(node, field, None)
                    if isinstance(child, list):
                        visit(child, type_only)
                for handler in getattr(node, "handlers", []):
                    visit(handler.body, type_only)
    visit(tree.body)
    return sorted(found, key=lambda item: (item["line"], item["name"], item["level"], item["type_only"]))


def _is_type_checking(node: ast.expr) -> bool:
    return ((isinstance(node, ast.Name) and node.id == "TYPE_CHECKING") or
            (isinstance(node, ast.Attribute) and node.attr == "TYPE_CHECKING"))


def _module_for_file(path: Path, root: Path) -> str:
    parts = list(path.relative_to(root).with_suffix("").parts)
    if parts[-1] == "__init__":
        parts.pop()
    return ".".join(parts)


def _relative_base(current: str, level: int, module: str, is_package: bool) -> str | None:
    package_parts = current.split(".") if is_package else current.split(".")[:-1]
    if not package_parts or level > len(package_parts) + 1:
        return None
    retained = package_parts[:len(package_parts) - level + 1]
    return ".".join(retained + ([module] if module else []))


def _resolve(imported: dict[str, Any], current: str, modules: set[str],
             is_package: bool) -> tuple[str | None, str | None]:
    if imported["level"]:
        base = _relative_base(current, imported["level"], imported["name"], is_package)
        if base is None:
            return None, "relative import escapes the discovered package"
    else:
        base = imported["name"]
    if not base:
        return None, "relative import has no resolvable module"
    candidates = [base]
    if imported.get("names"):
        candidates = [base + "." + name for name in imported["names"] if name != "*"] + [base]
    for candidate in candidates:
        if candidate in modules:
            return candidate, None
    return None, "import does not resolve to a discovered project module"


def _shortest_path(start: str, goal: str, graph: dict[str, list[str]]) -> list[str] | None:
    queue = [start]
    parents: dict[str, str | None] = {start: None}
    for node in queue:
        if node == goal:
            path = [node]
            while parents[path[-1]] is not None:
                path.append(parents[path[-1]])  # type: ignore[arg-type]
            return list(reversed(path))
        for neighbor in graph.get(node, []):
            if neighbor not in parents:
                parents[neighbor] = node
                queue.append(neighbor)
    return None


def _strong_components(graph: dict[str, list[str]]) -> list[list[str]]:
    visited: set[str] = set()
    finish_order: list[str] = []
    for start in sorted(graph):
        if start in visited:
            continue
        visited.add(start)
        stack = [(start, iter(graph.get(start, [])))]
        while stack:
            node, neighbors = stack[-1]
            neighbor = next(neighbors, None)
            if neighbor is None:
                stack.pop()
                finish_order.append(node)
                continue
            if neighbor not in visited:
                visited.add(neighbor)
                stack.append((neighbor, iter(graph.get(neighbor, []))))
    reverse = {node: [] for node in graph}
    for node, neighbors in graph.items():
        for neighbor in neighbors:
            reverse[neighbor].append(node)
    for neighbors in reverse.values():
        neighbors.sort()
    assigned: set[str] = set()
    result: list[list[str]] = []
    for start in reversed(finish_order):
        if start in assigned:
            continue
        component = []
        stack = [start]
        assigned.add(start)
        while stack:
            node = stack.pop()
            component.append(node)
            for neighbor in reversed(reverse[node]):
                if neighbor not in assigned:
                    assigned.add(neighbor)
                    stack.append(neighbor)
        if len(component) > 1 or start in graph.get(start, []):
            result.append(sorted(component))
    return sorted(result)


def analyze(root: str | Path, *, include_type_checking: bool = False, max_files: int = 20_000,
            max_file_bytes: int = 1_000_000, config: dict[str, Any] | None = None) -> dict[str, Any]:
    """Build an import graph and report unresolved names, cycles, and layer violations."""
    config = config or {}
    modules_by_name, diagnostics = discover(root, max_files=max_files, max_file_bytes=max_file_bytes)
    modules = set(modules_by_name)
    base = Path(root).resolve()
    edges: list[dict[str, Any]] = []
    for module in sorted(modules):
        for path in sorted(modules_by_name[module]):
            relative_path = path.relative_to(base).as_posix()
            if len(modules_by_name[module]) > 1:
                diagnostics.append({"kind": "ambiguous_module", "module": module, "path": relative_path,
                                    "message": "multiple files map to the same module"})
            try:
                if path.stat().st_size > max_file_bytes:
                    continue
                imports = extract_imports(path.read_text(encoding="utf-8"),
                                          include_type_checking=include_type_checking)
            except (OSError, UnicodeError, AnalysisError) as exc:
                diagnostics.append({"kind": "parse_error", "module": module, "path": relative_path,
                                    "message": str(exc)})
                continue
            for imported in imports:
                target, error = _resolve(imported, module, modules, path.name == "__init__.py")
                if target is None:
                    diagnostics.append({"kind": "unresolved_import", "module": module,
                                        "import": imported["name"], "line": imported["line"],
                                        "type_only": imported["type_only"], "message": error})
                else:
                    edges.append({"from": module, "to": target, "line": imported["line"],
                                  "type_only": imported["type_only"], "path": relative_path})
    edges.sort(key=lambda edge: (edge["from"], edge["to"], edge["line"], edge["path"], edge["type_only"]))
    graph = {name: [] for name in sorted(modules)}
    for edge in edges:
        graph[edge["from"]].append(edge["to"])
    for targets in graph.values():
        targets[:] = sorted(set(targets))
    cycles = []
    for component in _strong_components(graph):
        source = component[0]
        target = next((neighbor for neighbor in graph[source] if neighbor in component), source)
        path = _shortest_path(target, source, graph)
        cycles.append({"modules": component, "path": [source] + (path or [source])[1:] if target == source
                       else [source] + (path or [target, source])})
    layers = config.get("layers", {})
    ownership = config.get("ownership", {})
    if not isinstance(ownership, dict) or any(not isinstance(k, str) or not isinstance(v, str)
                                               for k, v in ownership.items()):
        raise AnalysisError("config ownership must map package prefixes to layer names")
    layers = {**layers, **ownership}
    if not isinstance(layers, dict) or any(not isinstance(k, str) or not isinstance(v, str)
                                            for k, v in layers.items()):
        raise AnalysisError("config layers must map module prefixes to layer names")
    violations = []
    rule_sets = {}
    for rule_kind in ("deny", "allow"):
        rules = config.get(rule_kind, [])
        if not isinstance(rules, list):
            raise AnalysisError(f"config {rule_kind} must be a list")
        if any(not isinstance(rule, dict) or not isinstance(rule.get("from"), str) or
               not isinstance(rule.get("to"), str) for rule in rules):
            raise AnalysisError(f"each {rule_kind} rule requires string from and to layers")
        rule_sets[rule_kind] = rules
    allowed_targets: dict[str, set[str]] = {}
    for rule in rule_sets["allow"]:
        allowed_targets.setdefault(rule["from"], set()).add(rule["to"])
    exceptions = config.get("exceptions", [])
    if not isinstance(exceptions, list) or any(not isinstance(item, dict) or
            not isinstance(item.get("from"), str) or not isinstance(item.get("to"), str)
            for item in exceptions):
        raise AnalysisError("config exceptions must contain string from and to module names")
    exception_pairs = {(item["from"], item["to"]) for item in exceptions}
    edge_evidence: dict[tuple[str, str], list[dict[str, Any]]] = {}
    for edge in edges:
        edge_evidence.setdefault((edge["from"], edge["to"]), []).append(edge)
    for source in sorted(modules):
        paths = _paths_from(source, graph)
        for target in sorted(paths):
            if source == target or (source, target) in exception_pairs:
                continue
            path = paths[target]
            source_layer = _layer(source, layers)
            target_layer = _layer(target, layers)
            if source_layer == target_layer:
                continue
            deny_rule = next((rule for rule in rule_sets["deny"]
                              if source_layer == rule["from"] and target_layer == rule["to"]), None)
            if deny_rule:
                violations.append({"kind": "forbidden_dependency" if len(path) > 2 else "forbidden_edge",
                                   "from": source, "to": target,
                                   "from_layer": source_layer, "to_layer": target_layer,
                                   "rule": deny_rule, "path": path,
                                   "evidence": [edge for pair in itertools.pairwise(path)
                                                for edge in edge_evidence.get(pair, [])],
                                   "cycle_path": None})
            allowed = allowed_targets.get(source_layer) if source_layer is not None else None
            if allowed is not None and target_layer not in allowed and deny_rule is None:
                violations.append({"kind": "disallowed_dependency" if len(path) > 2 else "disallowed_edge",
                                   "from": source, "to": target,
                                   "from_layer": source_layer, "to_layer": target_layer,
                                   "rule": {"from": source_layer, "to": sorted(allowed)},
                                   "path": path,
                                   "evidence": [edge for pair in itertools.pairwise(path)
                                                for edge in edge_evidence.get(pair, [])],
                                   "cycle_path": None})
    violations.sort(key=lambda item: (item["from"], item["to"], item["kind"], item["rule"]["from"], item["rule"]["to"]))
    diagnostics.sort(key=lambda item: (item.get("path", ""), item.get("module", ""), item.get("line", 0), item["kind"]))
    return {"schema_version": 1, "root": ".", "modules": sorted(modules), "edges": edges,
            "cycles": cycles, "violations": violations, "diagnostics": diagnostics,
            "summary": {"module_count": len(modules), "edge_count": len(edges),
                        "cycle_count": len(cycles), "violation_count": len(violations),
                        "unresolved_count": sum(item["kind"] == "unresolved_import" for item in diagnostics)}}


def _layer(module: str, layers: dict[str, str]) -> str | None:
    matches = [(prefix, layer) for prefix, layer in layers.items()
               if module == prefix or module.startswith(prefix + ".")]
    return max(matches, key=lambda item: len(item[0]))[1] if matches else None


def _paths_from(start: str, graph: dict[str, list[str]]) -> dict[str, list[str]]:
    paths = {start: [start]}
    queue = [start]
    for node in queue:
        for neighbor in graph.get(node, []):
            if neighbor not in paths:
                paths[neighbor] = paths[node] + [neighbor]
                queue.append(neighbor)
    return paths
