"""AST import extraction with stable source-span provenance."""

import ast
import tokenize
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True, order=True)
class ImportRef:
    module: str
    level: int
    names: tuple[str, ...]
    kind: str
    line: int
    column: int
    end_line: int
    end_column: int


def scan(path: Path, module_name: str) -> tuple[ImportRef, ...]:
    """Extract static imports and direct literal dynamic-import calls from a file."""
    with tokenize.open(path) as stream:
        source = stream.read()
    tree = ast.parse(source, filename=str(path))
    found: list[ImportRef] = []
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                found.append(_ref(alias.name, 0, (), "import", node))
        elif isinstance(node, ast.ImportFrom):
            found.append(
                _ref(
                    node.module or "",
                    node.level,
                    tuple(alias.name for alias in node.names),
                    "from",
                    node,
                )
            )
        elif isinstance(node, ast.Call) and _dynamic_import(node):
            target = _literal_target(node)
            found.append(_ref(target, 0, (), "dynamic", node))
    # AST traversal order is not source order for nested scopes.
    return tuple(
        sorted(
            set(found),
            key=lambda ref: (
                ref.line,
                ref.column,
                ref.end_line,
                ref.end_column,
                ref.kind,
                ref.module,
                ref.level,
                ref.names,
            ),
        )
    )


def _dynamic_import(node: ast.Call) -> bool:
    return (isinstance(node.func, ast.Name) and node.func.id == "__import__") or (
        isinstance(node.func, ast.Attribute)
        and isinstance(node.func.value, ast.Name)
        and node.func.value.id == "importlib"
        and node.func.attr == "import_module"
    )


def _literal_target(node: ast.Call) -> str:
    if node.args and isinstance(node.args[0], ast.Constant) and isinstance(node.args[0].value, str):
        return node.args[0].value
    return ""


def _ref(module: str, level: int, names: tuple[str, ...], kind: str, node: ast.AST) -> ImportRef:
    return ImportRef(
        module,
        level,
        names,
        kind,
        getattr(node, "lineno", 1),
        getattr(node, "col_offset", 0),
        getattr(node, "end_lineno", getattr(node, "lineno", 1)),
        getattr(node, "end_col_offset", getattr(node, "col_offset", 0)),
    )
