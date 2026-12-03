"""Typed relational algebra nodes and schema/type validation.

Column names in rows are stable keys.  Scans qualify local names with their
alias (``orders.customer_id``); projections and aggregates use their declared
output names.  This makes self joins unambiguous without carrying hidden
bindings through the executor.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any, TypeAlias


DataType: TypeAlias = str


class PlanValidationError(ValueError):
    """Raised when a plan refers to invalid columns or has invalid types."""


@dataclass(frozen=True)
class Column:
    name: str
    dtype: DataType = "any"


@dataclass(frozen=True)
class Ref:
    name: str


@dataclass(frozen=True)
class Literal:
    value: Any
    dtype: DataType | None = None


@dataclass(frozen=True)
class Compare:
    op: str
    left: Expr
    right: Expr


@dataclass(frozen=True)
class BoolOp:
    op: str
    terms: tuple[Expr, ...]


@dataclass(frozen=True)
class AggCall:
    function: str
    expr: Expr | None = None


Expr: TypeAlias = Ref | Literal | Compare | BoolOp


@dataclass(frozen=True)
class Scan:
    table: str
    columns: tuple[Column, ...]
    alias: str | None = None


@dataclass(frozen=True)
class Filter:
    child: Plan
    predicate: Expr


@dataclass(frozen=True)
class Project:
    child: Plan
    expressions: tuple[tuple[str, Expr], ...]


@dataclass(frozen=True)
class Join:
    left: Plan
    right: Plan
    on: Expr


@dataclass(frozen=True)
class Aggregate:
    child: Plan
    group_by: tuple[str, ...]
    aggregates: tuple[tuple[str, AggCall], ...]


Plan: TypeAlias = Scan | Filter | Project | Join | Aggregate

_DATA_TYPES = {"any", "bool", "int", "float", "str"}
_COMPARISONS = {"=", "==", "!=", "<>", "<", "<=", ">", ">="}


def _literal_type(value: Any) -> DataType:
    # bool must be checked before int because bool is an int subclass in Python.
    if isinstance(value, bool):
        return "bool"
    if isinstance(value, int):
        return "int"
    if isinstance(value, float):
        return "float"
    if isinstance(value, str):
        return "str"
    if value is None:
        return "any"
    raise PlanValidationError(f"unsupported literal value type: {type(value).__name__}")


def _compatible(left: DataType, right: DataType) -> bool:
    return left == "any" or right == "any" or left == right or {left, right} <= {"int", "float"}


def referenced_columns(expr: Expr) -> frozenset[str]:
    """Return the exact input keys used by an expression."""
    if isinstance(expr, Ref):
        return frozenset((expr.name,))
    if isinstance(expr, Literal):
        return frozenset()
    if isinstance(expr, Compare):
        return referenced_columns(expr.left) | referenced_columns(expr.right)
    if isinstance(expr, BoolOp):
        return frozenset().union(*(referenced_columns(term) for term in expr.terms))
    raise PlanValidationError(f"unsupported expression: {type(expr).__name__}")


def _expr_type(expr: Expr, columns: dict[str, DataType]) -> DataType:
    if isinstance(expr, Ref):
        if not isinstance(expr.name, str) or not expr.name:
            raise PlanValidationError("column references must use non-empty string names")
        if expr.name not in columns:
            raise PlanValidationError(f"unknown column {expr.name!r}")
        return columns[expr.name]
    if isinstance(expr, Literal):
        inferred = _literal_type(expr.value)
        if expr.dtype is None:
            return inferred
        if not isinstance(expr.dtype, str) or expr.dtype not in _DATA_TYPES:
            raise PlanValidationError(f"unsupported literal type {expr.dtype!r}")
        literal_matches = (
            expr.dtype == "any"
            or expr.dtype == inferred
            or (expr.dtype == "float" and inferred == "int")
            or (expr.dtype == "int" and inferred == "any")
        )
        if not literal_matches:
            raise PlanValidationError(
                f"literal {expr.value!r} does not match declared type {expr.dtype!r}"
            )
        return expr.dtype
    if isinstance(expr, Compare):
        if not isinstance(expr.op, str) or expr.op.lower() not in _COMPARISONS:
            raise PlanValidationError(f"unsupported comparison operator {expr.op!r}")
        left_type = _expr_type(expr.left, columns)
        right_type = _expr_type(expr.right, columns)
        if not _compatible(left_type, right_type):
            raise PlanValidationError(
                f"cannot compare values of type {left_type!r} and {right_type!r}"
            )
        if expr.op.lower() not in {"==", "!=", "=", "<>"} and (
            left_type == "bool" or right_type == "bool"
        ):
            raise PlanValidationError("ordering comparisons are not defined for booleans")
        return "bool"
    if isinstance(expr, BoolOp):
        if not isinstance(expr.op, str) or expr.op.lower() not in {"and", "or", "&&", "||"}:
            raise PlanValidationError(f"unsupported boolean operator {expr.op!r}")
        if not isinstance(expr.terms, (tuple, list)):
            raise PlanValidationError("boolean terms must be a sequence")
        if not expr.terms:
            raise PlanValidationError("boolean expression must contain at least one term")
        for term in expr.terms:
            if _expr_type(term, columns) != "bool":
                raise PlanValidationError("boolean operators require boolean terms")
        return "bool"
    raise PlanValidationError(f"unsupported expression: {type(expr).__name__}")


def _unique_names(names: list[str], context: str) -> None:
    if any(not isinstance(name, str) or not name for name in names):
        raise PlanValidationError(f"{context} names must be non-empty strings")
    if len(set(names)) != len(names):
        raise PlanValidationError(f"{context} contains duplicate names")


def _named_expressions(items: Any, context: str) -> tuple[tuple[str, Expr], ...]:
    """Validate the shape of named expression lists before inspecting them."""
    if not isinstance(items, (tuple, list)):
        raise PlanValidationError(f"{context} must be a sequence of name/expression pairs")
    pairs: list[tuple[str, Expr]] = []
    for item in items:
        if not isinstance(item, (tuple, list)) or len(item) != 2:
            raise PlanValidationError(f"{context} entries must be name/expression pairs")
        name, expression = item
        if not isinstance(name, str) or not name:
            raise PlanValidationError(f"{context} names must be non-empty strings")
        pairs.append((name, expression))
    return tuple(pairs)


def _infer_schema(plan: Plan) -> tuple[Column, ...]:
    if isinstance(plan, Scan):
        if not isinstance(plan.table, str) or not plan.table:
            raise PlanValidationError("scan table name must be non-empty")
        alias = plan.table if plan.alias is None else plan.alias
        if not isinstance(alias, str) or not alias or "." in alias:
            raise PlanValidationError("scan alias must be non-empty and cannot contain '.'")
        if not isinstance(plan.columns, (tuple, list)):
            raise PlanValidationError("scan columns must be a sequence of Column values")
        if any(not isinstance(column, Column) for column in plan.columns):
            raise PlanValidationError("scan columns must contain only Column values")
        local_names = [column.name for column in plan.columns]
        _unique_names(local_names, "scan schema")
        for column in plan.columns:
            if not isinstance(column.dtype, str) or column.dtype not in _DATA_TYPES:
                raise PlanValidationError(f"unsupported type {column.dtype!r} for {column.name!r}")
            if "." in column.name:
                raise PlanValidationError("scan column names are local names and cannot contain '.'")
        return tuple(Column(f"{alias}.{column.name}", column.dtype) for column in plan.columns)

    if isinstance(plan, Filter):
        child = _infer_schema(plan.child)
        if _expr_type(plan.predicate, {col.name: col.dtype for col in child}) != "bool":
            raise PlanValidationError("filter predicate must have boolean type")
        return child

    if isinstance(plan, Project):
        child = _infer_schema(plan.child)
        available = {col.name: col.dtype for col in child}
        expressions = _named_expressions(plan.expressions, "projection")
        names = [name for name, _ in expressions]
        _unique_names(names, "projection")
        return tuple(Column(name, _expr_type(expr, available)) for name, expr in expressions)

    if isinstance(plan, Join):
        left = _infer_schema(plan.left)
        right = _infer_schema(plan.right)
        combined = left + right
        _unique_names([col.name for col in combined], "join schema")
        if _expr_type(plan.on, {col.name: col.dtype for col in combined}) != "bool":
            raise PlanValidationError("join predicate must have boolean type")
        return combined

    if isinstance(plan, Aggregate):
        child = _infer_schema(plan.child)
        available = {col.name: col.dtype for col in child}
        if not isinstance(plan.group_by, (tuple, list)):
            raise PlanValidationError("group-by columns must be a sequence of names")
        _unique_names(list(plan.group_by), "group-by")
        for name in plan.group_by:
            if name not in available:
                raise PlanValidationError(f"unknown group-by column {name!r}")
        aggregate_items = _named_expressions(plan.aggregates, "aggregate")
        aggregate_names = [name for name, _ in aggregate_items]
        _unique_names(list(plan.group_by) + aggregate_names, "aggregate output")
        output = [Column(name, available[name]) for name in plan.group_by]
        for name, call in aggregate_items:
            if not isinstance(call, AggCall):
                raise PlanValidationError(f"aggregate {name!r} must contain an AggCall")
            if not isinstance(call.function, str) or not call.function:
                raise PlanValidationError(f"unsupported aggregate function {call.function!r}")
            function = call.function.lower()
            if function not in {"count", "sum", "min", "max"}:
                raise PlanValidationError(f"unsupported aggregate function {call.function!r}")
            if call.expr is None:
                if function != "count":
                    raise PlanValidationError(f"{function} requires an input expression")
                input_type = "any"
            else:
                input_type = _expr_type(call.expr, available)
            if function == "sum":
                if input_type not in {"int", "float", "any"}:
                    raise PlanValidationError("sum requires a numeric expression")
                result_type = input_type
            elif function == "count":
                result_type = "int"
            else:
                result_type = input_type
            output.append(Column(name, result_type))
        return tuple(output)

    raise PlanValidationError(f"unsupported plan node: {type(plan).__name__}")


def infer_schema(plan: Plan) -> tuple[Column, ...]:
    """Infer and validate a plan's output schema."""
    return _infer_schema(plan)


def validate_plan(plan: Plan) -> tuple[Column, ...]:
    """Validate the plan and return its inferred schema."""
    return infer_schema(plan)
