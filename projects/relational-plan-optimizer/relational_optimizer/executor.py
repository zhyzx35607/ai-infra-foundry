"""Small deterministic reference executor for the relational plan IR.

The executor favors simple, inspectable behavior over performance. In
particular, joins use a nested-loop implementation so its results can serve as
a semantic oracle for plans produced by the optimizer.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Iterable, Mapping

from .ir import (
    AggCall,
    Aggregate,
    BoolOp,
    Compare,
    Filter,
    Join,
    Literal,
    Plan,
    Project,
    Ref,
    Scan,
    validate_plan,
)


@dataclass(frozen=True)
class ExecutionCounters:
    """Work counters accumulated across the full plan execution.

    ``scan_rows`` counts source rows read, ``filter_input_rows`` and
    ``filter_output_rows`` count rows processed and retained by filter nodes,
    ``join_pairs`` counts candidate pairs checked by nested-loop joins,
    ``aggregate_groups`` counts groups emitted by aggregate nodes, and
    ``output_rows`` is the number of rows returned at the root.
    """

    scan_rows: int = 0
    filter_input_rows: int = 0
    filter_output_rows: int = 0
    join_pairs: int = 0
    aggregate_groups: int = 0
    output_rows: int = 0


@dataclass(frozen=True)
class ExecutionResult:
    """Rows and execution work counters returned by :func:`execute`."""

    rows: list[dict[str, Any]]
    counters: ExecutionCounters


@dataclass
class _MutableCounters:
    scan_rows: int = 0
    filter_input_rows: int = 0
    filter_output_rows: int = 0
    join_pairs: int = 0
    aggregate_groups: int = 0

    def freeze(self, output_rows: int) -> ExecutionCounters:
        return ExecutionCounters(
            scan_rows=self.scan_rows,
            filter_input_rows=self.filter_input_rows,
            filter_output_rows=self.filter_output_rows,
            join_pairs=self.join_pairs,
            aggregate_groups=self.aggregate_groups,
            output_rows=output_rows,
        )


def _truth(value: Any) -> bool:
    """Treat SQL NULL as unknown/false at a WHERE boundary."""

    return value is True


def evaluate(expression: Any, row: Mapping[str, Any]) -> Any:
    """Evaluate one scalar expression against a row.

    Comparisons involving ``None`` return ``None`` (SQL unknown); filter nodes
    retain only a literal ``True`` result. The IR validator checks expression
    shape and types, while this function still raises useful errors for plans
    constructed directly without validation.
    """

    if isinstance(expression, Ref):
        try:
            return row[expression.name]
        except KeyError as exc:
            raise ValueError(f"row has no column {expression.name!r}") from exc
    if isinstance(expression, Literal):
        return expression.value
    if isinstance(expression, Compare):
        left = evaluate(expression.left, row)
        right = evaluate(expression.right, row)
        if left is None or right is None:
            return None
        op = expression.op.lower()
        operations = {
            "=": lambda: left == right,
            "==": lambda: left == right,
            "!=": lambda: left != right,
            "<>": lambda: left != right,
            "<": lambda: left < right,
            "<=": lambda: left <= right,
            ">": lambda: left > right,
            ">=": lambda: left >= right,
        }
        try:
            operation = operations[op]
        except KeyError as exc:
            raise ValueError(f"unsupported comparison operator {expression.op!r}") from exc
        try:
            return operation()
        except TypeError as exc:
            raise ValueError(f"cannot compare {left!r} and {right!r} with {op}") from exc
    if isinstance(expression, BoolOp):
        op = expression.op.lower()
        if op in ("and", "&&"):
            values = [evaluate(term, row) for term in expression.terms]
            if any(value is False for value in values):
                return False
            if any(value is None for value in values):
                return None
            return all(value is True for value in values)
        if op in ("or", "||"):
            values = [evaluate(term, row) for term in expression.terms]
            if any(value is True for value in values):
                return True
            if any(value is None for value in values):
                return None
            return any(value is True for value in values)
        raise ValueError(f"unsupported boolean operator {expression.op!r}")
    raise TypeError(f"unsupported expression node: {type(expression).__name__}")


def _aggregate_value(call: AggCall, rows: list[Mapping[str, Any]]) -> Any:
    function = call.function.lower()
    if function == "count":
        if call.expr is None:
            return len(rows)
        return sum(evaluate(call.expr, row) is not None for row in rows)
    if function in ("sum", "min", "max"):
        if call.expr is None:
            raise ValueError(f"aggregate {function!r} requires an expression")
        values = [evaluate(call.expr, row) for row in rows]
        values = [value for value in values if value is not None]
        if not values:
            return None
        if function == "sum":
            try:
                return sum(values)
            except TypeError as exc:
                raise ValueError("sum aggregate requires numeric values") from exc
        try:
            return min(values) if function == "min" else max(values)
        except TypeError as exc:
            raise ValueError(f"{function} aggregate values are not comparable") from exc
    raise ValueError(f"unsupported aggregate function {call.function!r}")


def _scan(plan: Scan, tables: Mapping[str, Iterable[Mapping[str, Any]]], counters: _MutableCounters) -> list[dict[str, Any]]:
    if plan.table not in tables:
        raise ValueError(f"no input rows supplied for table {plan.table!r}")
    alias = plan.table if plan.alias is None else plan.alias
    output: list[dict[str, Any]] = []
    for row_number, source in enumerate(tables[plan.table]):
        counters.scan_rows += 1
        projected: dict[str, Any] = {}
        for column in plan.columns:
            try:
                value = source[column.name]
            except KeyError as exc:
                raise ValueError(
                    f"table {plan.table!r} row {row_number} has no column {column.name!r}"
                ) from exc
            key = f"{alias}.{column.name}"
            if key in projected:
                raise ValueError(f"scan produces duplicate column {key!r}")
            projected[key] = value
        output.append(projected)
    return output


def _execute(plan: Plan, tables: Mapping[str, Iterable[Mapping[str, Any]]], counters: _MutableCounters) -> list[dict[str, Any]]:
    if isinstance(plan, Scan):
        return _scan(plan, tables, counters)
    if isinstance(plan, Filter):
        rows = _execute(plan.child, tables, counters)
        kept: list[dict[str, Any]] = []
        counters.filter_input_rows += len(rows)
        for row in rows:
            if _truth(evaluate(plan.predicate, row)):
                kept.append(row)
        counters.filter_output_rows += len(kept)
        return kept
    if isinstance(plan, Project):
        rows = _execute(plan.child, tables, counters)
        result: list[dict[str, Any]] = []
        names = [name for name, _ in plan.expressions]
        if len(names) != len(set(names)):
            raise ValueError("projection contains duplicate output names")
        for row in rows:
            result.append({name: evaluate(expr, row) for name, expr in plan.expressions})
        return result
    if isinstance(plan, Join):
        left_rows = _execute(plan.left, tables, counters)
        right_rows = _execute(plan.right, tables, counters)
        if left_rows and right_rows and (set(left_rows[0]) & set(right_rows[0])):
            duplicates = sorted(set(left_rows[0]) & set(right_rows[0]))
            raise ValueError(f"join inputs contain duplicate columns: {', '.join(duplicates)}")
        result = []
        for left in left_rows:
            for right in right_rows:
                counters.join_pairs += 1
                combined = dict(left)
                combined.update(right)
                if _truth(evaluate(plan.on, combined)):
                    result.append(combined)
        return result
    if isinstance(plan, Aggregate):
        rows = _execute(plan.child, tables, counters)
        groups: dict[tuple[Any, ...], list[Mapping[str, Any]]] = {}
        if plan.group_by:
            for row in rows:
                key = tuple(row[name] for name in plan.group_by)
                try:
                    groups.setdefault(key, []).append(row)
                except TypeError as exc:
                    raise ValueError("aggregate group keys must be hashable scalar values") from exc
        else:
            # SQL global aggregation yields one row even when its input is empty.
            groups[()] = rows

        result: list[dict[str, Any]] = []
        for key, group_rows in groups.items():
            output = {name: value for name, value in zip(plan.group_by, key)}
            for name, call in plan.aggregates:
                output[name] = _aggregate_value(call, group_rows)
            result.append(output)
        counters.aggregate_groups += len(result)
        return result
    raise TypeError(f"unsupported plan node: {type(plan).__name__}")


def execute(plan: Plan, tables: Mapping[str, Iterable[Mapping[str, Any]]]) -> ExecutionResult:
    """Execute ``plan`` over in-memory table rows and report deterministic work.

    Table values may be any iterable of mappings. A scan reads local names from
    each source mapping and returns keys qualified by its alias (or table name).
    Input iterables are consumed once per scan operator.
    """

    validate_plan(plan)
    # Materialize once so repeated scans (such as a self join) see the same
    # relation even when a caller supplied a one-shot iterator.
    materialized = {name: tuple(dict(row) for row in source) for name, source in tables.items()}
    counters = _MutableCounters()
    rows = _execute(plan, materialized, counters)
    return ExecutionResult(rows=rows, counters=counters.freeze(len(rows)))
