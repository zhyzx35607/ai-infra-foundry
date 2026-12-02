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
    scope: str = "module"
    guard: str = "eager"


def scan(path: Path, module_name: str) -> tuple[ImportRef, ...]:
    with tokenize.open(path) as stream:
        source = stream.read()
    tree = ast.parse(source, filename=str(path))
    found: list[ImportRef] = []
    def visit(node: ast.AST, scope: str = "module", guard: str = "eager") -> None:
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)):
            for child in ast.iter_child_nodes(node):
                visit(child, "function", guard)
            return
        if isinstance(node, ast.If) and _type_checking(node.test):
            for child in node.body:
                visit(child, scope, "type-checking")
            for child in node.orelse:
                visit(child, scope, guard)
            return
        if isinstance(node, (ast.Try, getattr(ast, "TryStar", ast.Try))):
            optional = any(_handles_import_error(handler.type) for handler in node.handlers)
            for child in node.body:
                visit(child, scope, "import-error" if optional else guard)
            for handler in node.handlers:
                visit(handler, scope, guard)
            for child in node.orelse + node.finalbody:
                visit(child, scope, guard)
            return
        if isinstance(node, ast.Import):
            found.extend(_ref(alias.name, 0, (), "import", node, scope, guard) for alias in node.names)
        elif isinstance(node, ast.ImportFrom):
            found.append(_ref(node.module or "", node.level,
                              tuple(alias.name for alias in node.names), "from", node, scope, guard))
        elif isinstance(node, ast.Call) and _dynamic_import(node):
            literal = node.args[0].value if node.args and isinstance(node.args[0], ast.Constant) else ""
            found.append(_ref(str(literal), 0, (), "dynamic", node, scope, guard))
        for child in ast.iter_child_nodes(node):
            visit(child, scope, guard)

    visit(tree)
    # AST traversal order is not source order for nested scopes.
    return tuple(sorted(set(found), key=lambda ref: (ref.line, ref.column, ref.kind, ref.module)))


def _dynamic_import(node: ast.Call) -> bool:
    return (isinstance(node.func, ast.Name) and node.func.id == "__import__") or (
        isinstance(node.func, ast.Attribute)
        and isinstance(node.func.value, ast.Name)
        and node.func.value.id == "importlib"
        and node.func.attr == "import_module"
    )


def _type_checking(node: ast.AST) -> bool:
    return (isinstance(node, ast.Name) and node.id == "TYPE_CHECKING") or (
        isinstance(node, ast.Attribute) and node.attr == "TYPE_CHECKING")


def _handles_import_error(node: ast.AST | None) -> bool:
    if node is None:
        return False
    if isinstance(node, ast.Name):
        return node.id == "ImportError"
    if isinstance(node, ast.Tuple):
        return any(_handles_import_error(item) for item in node.elts)
    return False


def _ref(module: str, level: int, names: tuple[str, ...], kind: str, node: ast.AST,
         scope: str = "module", guard: str = "eager") -> ImportRef:
    return ImportRef(
        module,
        level,
        names,
        kind,
        getattr(node, "lineno", 1),
        getattr(node, "col_offset", 0),
        getattr(node, "end_lineno", getattr(node, "lineno", 1)),
        getattr(node, "end_col_offset", getattr(node, "col_offset", 0)),
        scope,
        guard,
    )
