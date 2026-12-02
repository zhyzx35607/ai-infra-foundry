"""Conservative, source-located analysis of common asyncio task lifecycles."""

from __future__ import annotations

import ast
from dataclasses import asdict, dataclass
from pathlib import Path


@dataclass(frozen=True, slots=True)
class Finding:
    rule: str
    message: str
    path: str
    line: int
    column: int
    end_line: int
    end_column: int
    confidence: str
    evidence: tuple[str, ...]

    def to_dict(self) -> dict[str, object]:
        result = asdict(self)
        result["evidence"] = list(self.evidence)
        return result


def _name(node: ast.AST) -> str | None:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        return f"{_name(node.value)}.{node.attr}" if _name(node.value) else node.attr
    return None


def _is_create(node: ast.AST) -> bool:
    name = _name(node.func) if isinstance(node, ast.Call) else None
    return bool(name and name.endswith(("create_task", "ensure_future")))


def _task_group_call(node: ast.AST) -> bool:
    return isinstance(node, ast.Call) and (_name(node.func) or "").endswith("TaskGroup")


class _FunctionAnalyzer:
    def __init__(self, path: str, tree: ast.FunctionDef | ast.AsyncFunctionDef) -> None:
        self.path = path
        self.tree = tree
        self.findings: list[Finding] = []
        self.tasks: dict[str, ast.AST] = {}
        self.resolved: set[str] = set()
        self.container_owned: set[str] = set()
        self.group_names: set[str] = set()
        self.created: list[tuple[ast.AST, str | None]] = []

    def _record(self, node: ast.AST, rule: str, message: str, confidence: str, evidence: list[str]) -> None:
        self.findings.append(Finding(
            rule, message, self.path, getattr(node, "lineno", 1), getattr(node, "col_offset", 0),
            getattr(node, "end_lineno", getattr(node, "lineno", 1)),
            getattr(node, "end_col_offset", getattr(node, "col_offset", 0)), confidence,
            tuple(evidence),
        ))

    def _scan_expr(self, node: ast.AST, awaited: bool = False, gathered: bool = False) -> None:
        if isinstance(node, ast.Name) and (awaited or gathered) and node.id in self.tasks:
            task_node = self.tasks[node.id]
            self.resolved.update(name for name, candidate in self.tasks.items() if candidate is task_node)
            return
        if _is_create(node):
            name = getattr(node, "_assigned_name", None)
            self.created.append((node, name))
            if awaited or gathered:
                self.resolved.add(name or f"@{node.lineno}")
            return
        if isinstance(node, ast.Call) and (_name(node.func) or "").endswith("gather"):
            for arg in node.args:
                self._scan_expr(arg, gathered=True)
            for keyword in node.keywords:
                self._scan_expr(keyword.value, gathered=True)
            return
        for child in ast.iter_child_nodes(node):
            self._scan_expr(child, awaited=awaited)

    def _bind(self, target: ast.AST, value: ast.AST) -> None:
        if isinstance(target, ast.Name):
            if _is_create(value):
                self.tasks[target.id] = value
                self.created.append((value, target.id))
            elif isinstance(value, ast.Name) and value.id in self.tasks:
                self.tasks[target.id] = self.tasks[value.id]
            elif isinstance(value, (ast.List, ast.Tuple, ast.Set)):
                for item in value.elts:
                    self._scan_expr(item)
                    if isinstance(item, ast.Name) and item.id in self.tasks:
                        self.container_owned.add(item.id)
            else:
                self._scan_expr(value)
        elif isinstance(target, (ast.Tuple, ast.List)):
            self._scan_expr(value)

    def _block(self, statements: list[ast.stmt], in_group: bool = False) -> None:
        for statement in statements:
            if isinstance(statement, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)):
                continue
            if isinstance(statement, ast.AsyncWith | ast.With):
                is_group = any(_task_group_call(item.context_expr) for item in statement.items)
                for item in statement.items:
                    if item.optional_vars and isinstance(item.optional_vars, ast.Name) and is_group:
                        self.group_names.add(item.optional_vars.id)
                self._block(statement.body, in_group or is_group)
                continue
            if isinstance(statement, ast.Assign):
                for target in statement.targets:
                    self._bind(target, statement.value)
                continue
            if isinstance(statement, ast.AnnAssign) and statement.value:
                self._bind(statement.target, statement.value)
                continue
            if isinstance(statement, ast.Expr):
                self._scan_expr(statement.value, awaited=isinstance(statement.value, ast.Await))
                continue
            if isinstance(statement, ast.Await):
                self._scan_expr(statement.value, awaited=True)
                continue
            if isinstance(statement, ast.Return):
                if isinstance(statement.value, ast.Name) and statement.value.id in self.tasks:
                    task_node = self.tasks[statement.value.id]
                    self.resolved.update(name for name, candidate in self.tasks.items() if candidate is task_node)
                self._scan_expr(statement.value) if statement.value else None
                continue
            if isinstance(statement, ast.Call):
                function = _name(statement.func) or ""
                if function.endswith(".cancel") and isinstance(statement.func, ast.Attribute):
                    receiver = _name(statement.func.value)
                    if receiver in self.tasks:
                        task_node = self.tasks[receiver]
                        self.resolved.update(name for name, candidate in self.tasks.items() if candidate is task_node)
                if isinstance(statement.func, ast.Attribute) and statement.func.attr in {"append", "add", "update"}:
                    for arg in statement.args:
                        if isinstance(arg, ast.Name) and arg.id in self.tasks:
                            task_node = self.tasks[arg.id]
                            self.container_owned.update(name for name, candidate in self.tasks.items() if candidate is task_node)
                self._scan_expr(statement)
                continue
            if isinstance(statement, ast.If):
                before = dict(self.tasks), set(self.resolved), set(self.container_owned)
                self._block(statement.body, in_group)
                left = dict(self.tasks), set(self.resolved), set(self.container_owned)
                self.tasks, self.resolved, self.container_owned = dict(before[0]), set(before[1]), set(before[2])
                self._block(statement.orelse, in_group)
                right = dict(self.tasks), set(self.resolved), set(self.container_owned)
                self.tasks = {**left[0], **right[0]}
                self.resolved = left[1] & right[1]
                self.container_owned = left[2] & right[2]
                continue
            if isinstance(statement, (ast.For, ast.AsyncFor, ast.While)):
                self._block(statement.body, in_group)
                self._block(statement.orelse, in_group)
                continue
            if isinstance(statement, ast.Try):
                self._block(statement.body, in_group)
                for handler in statement.handlers:
                    self._block(handler.body, in_group)
                self._block(statement.orelse, in_group)
                self._block(statement.finalbody, in_group)
                continue
            self._scan_expr(statement)

    def run(self) -> list[Finding]:
        self._block(self.tree.body)
        for node, name in self.created:
            if name and name in self.resolved:
                continue
            if name and name in self.container_owned:
                continue
            if name is None and f"@{node.lineno}" in self.resolved:
                continue
            in_group = any(
                isinstance(parent, (ast.With, ast.AsyncWith))
                and any(_task_group_call(item.context_expr) for item in parent.items)
                for parent in ast.walk(self.tree)
                if node in ast.walk(parent)
            )
            if in_group:
                continue
            self._record(node, "ASYNC001", "Created task has no proven owner or lifecycle observation",
                         "medium" if name else "high",
                         [f"task created at line {node.lineno}", "no await, cancellation, returned ownership, container storage, or TaskGroup join was found"])
        return sorted(self.findings, key=lambda item: (item.line, item.column, item.rule))


def analyze_source(source: str, path: str = "<string>") -> list[Finding]:
    """Analyze Python source and return deterministic task-lifecycle findings."""
    tree = ast.parse(source, filename=path)
    findings: list[Finding] = []
    for node in ast.walk(tree):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            findings.extend(_FunctionAnalyzer(path, node).run())
    return sorted(findings, key=lambda item: (item.path, item.line, item.column, item.rule))


def analyze_file(path: str | Path) -> list[Finding]:
    file_path = Path(path)
    return analyze_source(file_path.read_text(encoding="utf-8"), str(file_path))
