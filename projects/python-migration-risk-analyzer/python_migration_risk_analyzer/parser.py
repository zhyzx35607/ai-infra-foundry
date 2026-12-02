"""Bounded AST extraction; migration code is parsed but never imported or executed."""

from __future__ import annotations

import ast
from pathlib import Path

from .model import Diagnostic, Migration, Operation

MAX_FILE_BYTES = 1_000_000
MAX_FILES = 10_000
MAX_AST_NODES = 100_000


class ParseFailure(ValueError):
    def __init__(self, diagnostic: Diagnostic):
        self.diagnostic = diagnostic
        super().__init__(diagnostic.message)


def _literal(node: ast.expr) -> object:
    try:
        return ast.literal_eval(node)
    except (ValueError, TypeError, SyntaxError, MemoryError, RecursionError):
        return None


def _identifier(value: object) -> str | None:
    if isinstance(value, str) and value.strip():
        return value.strip()
    return None


def _parents(value: object) -> tuple[str, ...]:
    if value is None:
        return ()
    values = value if isinstance(value, (tuple, list)) else (value,)
    return tuple(dict.fromkeys(item.strip() for item in values if isinstance(item, str) and item.strip()))


def _call_name(node: ast.expr) -> str:
    parts: list[str] = []
    while isinstance(node, ast.Attribute):
        parts.append(node.attr)
        node = node.value
    if isinstance(node, ast.Name):
        parts.append(node.id)
    return ".".join(reversed(parts))


def _operations(tree: ast.Module, source: str) -> tuple[Operation, ...]:
    result: list[Operation] = []
    for node in ast.walk(tree):
        if not isinstance(node, ast.Call):
            continue
        name = _call_name(node.func).lower()
        leaf = name.rsplit(".", 1)[-1]
        kind = ""
        destructive = irreversible = False
        if leaf in {"drop_table", "drop_column", "drop_index", "drop_constraint", "delete_table"}:
            kind, destructive = leaf, True
        elif leaf in {"execute", "executescript", "run_sql", "raw_sql"}:
            kind = "raw_sql"
            sql = next((_literal(arg) for arg in node.args if isinstance(_literal(arg), str)), "")
            destructive = isinstance(sql, str) and any(word in sql.upper() for word in
                                                        ("DROP ", "TRUNCATE ", "DELETE FROM "))
            irreversible = not any(word in sql.upper() for word in ("CREATE ", "ALTER ")) if isinstance(sql, str) else True
        elif leaf in {"alter_column", "modify_column", "add_column", "add_table", "create_table", "create_index"}:
            kind = leaf
        if kind:
            evidence = ast.get_source_segment(source, node) or f"{name}(...)"
            result.append(Operation(kind, node.lineno, evidence, destructive, irreversible))
    return tuple(sorted(result, key=lambda op: (op.line, op.kind)))


def parse_file(path: Path, root: Path) -> tuple[Migration | None, tuple[Diagnostic, ...]]:
    relative = path.relative_to(root).as_posix()
    try:
        if path.stat().st_size > MAX_FILE_BYTES:
            raise ParseFailure(Diagnostic("INPUT_TOO_LARGE", "migration exceeds size limit", relative, 1))
        source = path.read_text(encoding="utf-8")
        tree = ast.parse(source, filename=relative)
        if sum(1 for _ in ast.walk(tree)) > MAX_AST_NODES:
            raise ParseFailure(Diagnostic("AST_TOO_LARGE", "migration exceeds AST node limit", relative, 1))
    except ParseFailure as exc:
        return None, (exc.diagnostic,)
    except (OSError, UnicodeError, SyntaxError) as exc:
        line = getattr(exc, "lineno", None) or 1
        return None, (Diagnostic("PARSE_ERROR", str(exc), relative, line),)

    values: dict[str, tuple[object, int]] = {}
    for node in tree.body:
        if isinstance(node, (ast.Assign, ast.AnnAssign)):
            targets = node.targets if isinstance(node, ast.Assign) else [node.target]
            value = node.value
            if value is None:
                continue
            for target in targets:
                if isinstance(target, ast.Name) and target.id in {"revision", "down_revision", "migration_id", "depends_on"}:
                    values[target.id] = (_literal(value), node.lineno)

    identifier_value = values.get("revision", values.get("migration_id", (None, 1)))
    ident = _identifier(identifier_value[0])
    if ident is None:
        return None, (Diagnostic("MISSING_IDENTIFIER", "no literal revision or migration_id", relative, 1),)
    parent_value, _ = values.get("down_revision", values.get("depends_on", (None, 1)))
    return Migration(ident, _parents(parent_value), relative, identifier_value[1], _operations(tree, source)), ()


def discover(root: Path) -> tuple[list[Migration], list[Diagnostic]]:
    paths = sorted(root.rglob("*.py"), key=lambda path: path.relative_to(root).as_posix())
    if len(paths) > MAX_FILES:
        return [], [Diagnostic("TOO_MANY_FILES", f"migration count exceeds {MAX_FILES}", ".", 1)]
    migrations: list[Migration] = []
    diagnostics: list[Diagnostic] = []
    for path in paths:
        migration, issues = parse_file(path, root)
        diagnostics.extend(issues)
        if migration is not None:
            migrations.append(migration)
    return migrations, diagnostics
