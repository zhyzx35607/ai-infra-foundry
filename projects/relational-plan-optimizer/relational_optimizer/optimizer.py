"""Statistics-aware relational plan estimation and optimization.

The optimizer deliberately supports a compact relational algebra. It estimates
cardinality from table and per-column statistics, pushes safe inner-join
predicates towards scans, prunes columns that cannot affect projected results,
and uses bounded subset dynamic programming for join ordering.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from itertools import combinations
from math import isfinite, prod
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
    infer_schema,
    validate_plan,
)


@dataclass(frozen=True)
class ColumnStats:
    """Basic distribution statistics for one input column.

    ``ndv`` is the estimated number of distinct non-null values. Optional
    bounds enable uniform-distribution range estimates. Invalid or missing
    values are sanitized by the estimator rather than trusted blindly.
    """

    ndv: float
    null_fraction: float = 0.0
    min_value: Any = None
    max_value: Any = None
    # Estimated fraction of all rows for selected non-null values. Fractions
    # make the statistic portable when the table's row count changes.
    value_frequencies: Mapping[Any, float] = field(default_factory=dict)


@dataclass(frozen=True)
class TableStats:
    """Statistics for a base relation; column keys use local scan names."""

    row_count: float
    columns: Mapping[str, ColumnStats] = field(default_factory=dict)
    row_width: int = 8


@dataclass(frozen=True)
class StatsCatalog:
    """Statistics keyed by the table names used by :class:`Scan`."""

    tables: Mapping[str, TableStats] = field(default_factory=dict)


@dataclass(frozen=True)
class PlanEstimate:
    """Estimated result size and cumulative work for a plan subtree."""

    row_count: float
    cpu_cost: float
    memory_bytes: float
    total_cost: float
    row_width: float = 8.0
    column_ndv: Mapping[str, float] = field(default_factory=dict)
    column_null_fraction: Mapping[str, float] = field(default_factory=dict)


@dataclass(frozen=True)
class OptimizationResult:
    """Optimized plan, cost comparison, fired rules, and search effort."""

    plan: Plan
    before: PlanEstimate
    after: PlanEstimate
    rules: tuple[str, ...]
    search_states: int


def _rows(value: float) -> float:
    if not isfinite(value) or value < 0:
        return 0.0
    return value


def _bounded_ndv(value: float, rows: float) -> float:
    return max(1.0, min(_rows(value), max(1.0, rows))) if rows > 0 else 1.0


def _refs(expression: Any) -> set[str]:
    if isinstance(expression, Ref):
        return {expression.name}
    if isinstance(expression, Compare):
        return _refs(expression.left) | _refs(expression.right)
    if isinstance(expression, BoolOp):
        result: set[str] = set()
        for term in expression.terms:
            result.update(_refs(term))
        return result
    return set()


def _stats_for_ref(
    name: str,
    ndv: Mapping[str, float],
    null_fraction: Mapping[str, float],
) -> tuple[float | None, float]:
    return ndv.get(name), max(0.0, min(1.0, null_fraction.get(name, 0.0)))


def _literal_value(expression: Any) -> tuple[bool, Any]:
    return (True, expression.value) if isinstance(expression, Literal) else (False, None)


def _range_fraction(column: str, op: str, value: Any, stats: Mapping[str, ColumnStats]) -> float:
    column_stats = stats.get(column)
    if column_stats is None or column_stats.min_value is None or column_stats.max_value is None:
        return 0.33
    low, high = column_stats.min_value, column_stats.max_value
    try:
        span = float(high - low)
        if not isfinite(span):
            return 0.5
        if span == 0:
            if op in ("<", "<="):
                return 1.0 if high < value or (op == "<=" and high == value) else 0.0
            if op in (">", ">="):
                return 1.0 if low > value or (op == ">=" and low == value) else 0.0
            return 0.33
        position = max(0.0, min(1.0, float(value - low) / span))
        if op in ("<", "<="):
            return position if op == "<" else min(1.0, position + 1.0 / max(1.0, column_stats.ndv))
        if op in (">", ">="):
            remainder = 1.0 - position
            return remainder if op == ">" else min(1.0, remainder + 1.0 / max(1.0, column_stats.ndv))
    except (TypeError, ValueError, OverflowError):
        return 0.33
    return 0.33


def _comparison_selectivity(
    expression: Compare,
    ndv: Mapping[str, float],
    null_fraction: Mapping[str, float],
    base_columns: Mapping[str, ColumnStats],
) -> float:
    op = expression.op.lower()
    if op == "==":
        op = "="
    if op == "<>":
        op = "!="

    left_refs = _refs(expression.left)
    right_refs = _refs(expression.right)
    left_literal, left_value = _literal_value(expression.left)
    right_literal, right_value = _literal_value(expression.right)

    ref_name: str | None = None
    literal: Any = None
    if len(left_refs) == 1 and right_literal:
        ref_name, literal = next(iter(left_refs)), right_value
    elif len(right_refs) == 1 and left_literal:
        ref_name, literal = next(iter(right_refs)), left_value
        op = {"<": ">", "<=": ">=", ">": "<", ">=": "<="}.get(op, op)

    if ref_name is not None:
        distinct, nulls = _stats_for_ref(ref_name, ndv, null_fraction)
        if distinct is None:
            return 0.1 if op in ("=", "!=") else 0.33
        non_null = 1.0 - nulls
        if literal is None:
            # SQL comparisons with NULL are unknown and never pass a filter.
            return 0.0
        if op == "=":
            column_stats = base_columns.get(ref_name)
            if column_stats is not None and literal in column_stats.value_frequencies:
                frequency = float(column_stats.value_frequencies[literal])
                if isfinite(frequency) and frequency >= 0.0:
                    return min(non_null, frequency)
            return min(1.0, non_null / max(1.0, distinct))
        if op == "!=":
            return max(0.0, non_null * (1.0 - 1.0 / max(1.0, distinct)))
        if op in ("<", "<=", ">", ">="):
            return max(0.0, min(1.0, non_null * _range_fraction(ref_name, op, literal, base_columns)))

    if len(left_refs) == 1 and len(right_refs) == 1 and op in ("=", "!=", "<>"):
        left_name, right_name = next(iter(left_refs)), next(iter(right_refs))
        if left_name == right_name:
            non_null = 1.0 - max(0.0, min(1.0, null_fraction.get(left_name, 0.0)))
            return non_null if op == "=" else 0.0
        left_ndv = ndv.get(left_name)
        right_ndv = ndv.get(right_name)
        if op == "=":
            left_stats = base_columns.get(left_name)
            right_stats = base_columns.get(right_name)
            if (
                left_stats is not None
                and right_stats is not None
                and left_stats.value_frequencies
                and right_stats.value_frequencies
            ):
                # When a fixture supplies frequency maps, their dot product
                # captures skew that NDV-only estimates miss. The frequencies
                # are fractions of all rows, so NULLs do not contribute.
                return min(
                    1.0,
                    sum(
                        max(0.0, float(left_stats.value_frequencies[value]))
                        * max(0.0, float(right_stats.value_frequencies[value]))
                        for value in sorted(
                            left_stats.value_frequencies.keys()
                            & right_stats.value_frequencies.keys(),
                            key=repr,
                        )
                    ),
                )
            if left_ndv is None or right_ndv is None:
                return 0.1
            return (1.0 - null_fraction.get(left_name, 0.0)) * (1.0 - null_fraction.get(right_name, 0.0)) / max(1.0, left_ndv, right_ndv)
        if left_ndv and right_ndv:
            return max(0.0, 1.0 - 1.0 / max(1.0, left_ndv, right_ndv))
    if op in ("=", "==") and left_literal and right_literal:
        return 1.0 if left_value == right_value else 0.0
    return 0.1 if op in ("=", "!=") else 0.33


def _predicate_selectivity(
    expression: Any,
    ndv: Mapping[str, float],
    null_fraction: Mapping[str, float],
    base_columns: Mapping[str, ColumnStats],
) -> float:
    if isinstance(expression, Compare):
        return max(0.0, min(1.0, _comparison_selectivity(expression, ndv, null_fraction, base_columns)))
    if isinstance(expression, BoolOp):
        op = expression.op.lower()
        fractions = [
            _predicate_selectivity(term, ndv, null_fraction, base_columns)
            for term in expression.terms
        ]
        if op in ("and", "&&"):
            return prod(fractions)
        if op in ("or", "||"):
            return 1.0 - prod(1.0 - fraction for fraction in fractions)
    if isinstance(expression, Literal):
        return 1.0 if expression.value is True else 0.0
    return 0.1


def _combine_and(expressions: Iterable[Any]) -> Any:
    items = tuple(expressions)
    if len(items) == 1:
        return items[0]
    return BoolOp("and", items)


def estimate(plan: Plan, stats: StatsCatalog) -> PlanEstimate:
    """Estimate cardinality and cumulative CPU, memory, and total cost.

    CPU cost is measured in row-equivalent work units. Hash-join memory is the
    estimated build-side bytes; total cost adds a spill-sensitive memory term
    at one cost unit per KiB. Every node includes the costs of its descendants.
    """

    if isinstance(plan, Scan):
        table = stats.tables.get(plan.table)
        if table is None:
            raise ValueError(f"statistics missing for table {plan.table!r}")
        rows = _rows(float(table.row_count))
        alias = plan.table if plan.alias is None else plan.alias
        ndv: dict[str, float] = {}
        nulls: dict[str, float] = {}
        for column in plan.columns:
            column_stats = table.columns.get(column.name)
            key = f"{alias}.{column.name}"
            if column_stats is not None:
                ndv[key] = _bounded_ndv(float(column_stats.ndv), rows)
                nulls[key] = max(0.0, min(1.0, float(column_stats.null_fraction)))
            else:
                ndv[key] = max(1.0, min(rows, rows * 0.5)) if rows else 1.0
                nulls[key] = 0.0
        width = max(1.0, float(table.row_width) * len(plan.columns) / max(1, len(table.columns)))
        cpu = rows
        return PlanEstimate(rows, cpu, 0.0, cpu, width, ndv, nulls)

    if isinstance(plan, Filter):
        child = estimate(plan.child, stats)
        base_columns: dict[str, ColumnStats] = {}
        _collect_base_columns(plan.child, stats, base_columns)
        selectivity = _predicate_selectivity(
            plan.predicate, child.column_ndv, child.column_null_fraction, base_columns
        )
        rows = _rows(child.row_count * selectivity)
        cpu = child.cpu_cost + child.row_count
        width = child.row_width
        ndv = {name: min(value, rows) if rows else 1.0 for name, value in child.column_ndv.items()}
        return PlanEstimate(rows, cpu, child.memory_bytes, cpu + child.memory_bytes / 1024.0, width, ndv, child.column_null_fraction)

    if isinstance(plan, Project):
        child = estimate(plan.child, stats)
        ndv: dict[str, float] = {}
        nulls: dict[str, float] = {}
        for output, expression in plan.expressions:
            if isinstance(expression, Ref):
                if expression.name in child.column_ndv:
                    ndv[output] = child.column_ndv[expression.name]
                if expression.name in child.column_null_fraction:
                    nulls[output] = child.column_null_fraction[expression.name]
            else:
                ndv[output] = min(max(1.0, child.row_count), child.row_count)
                nulls[output] = 0.0
        width = max(1.0, 8.0 * len(plan.expressions))
        cpu = child.cpu_cost + child.row_count * len(plan.expressions)
        return PlanEstimate(child.row_count, cpu, child.memory_bytes, cpu + child.memory_bytes / 1024.0, width, ndv, nulls)

    if isinstance(plan, Aggregate):
        child = estimate(plan.child, stats)
        if not plan.group_by:
            rows = 1.0
        else:
            groups = []
            for name in plan.group_by:
                groups.append(child.column_ndv.get(name, max(1.0, child.row_count * 0.1)))
            rows = min(child.row_count, prod(max(1.0, value) for value in groups)) if child.row_count else 0.0
        ndv: dict[str, float] = {}
        nulls: dict[str, float] = {}
        for name in plan.group_by:
            ndv[name] = min(child.column_ndv.get(name, max(1.0, rows)), max(1.0, rows))
            nulls[name] = child.column_null_fraction.get(name, 0.0)
        for name, call in plan.aggregates:
            ndv[name] = min(max(1.0, rows), max(1.0, child.row_count * 0.1))
            nulls[name] = 0.0 if call.function.lower() == "count" else 0.1
        cpu = child.cpu_cost + child.row_count * max(1, len(plan.aggregates) + len(plan.group_by))
        width = max(1.0, 8.0 * (len(plan.group_by) + len(plan.aggregates)))
        memory = max(child.memory_bytes, rows * width)
        return PlanEstimate(rows, cpu, memory, cpu + memory / 1024.0, width, ndv, nulls)

    if isinstance(plan, Join):
        left = estimate(plan.left, stats)
        right = estimate(plan.right, stats)
        all_ndv = dict(left.column_ndv)
        all_ndv.update(right.column_ndv)
        all_nulls = dict(left.column_null_fraction)
        all_nulls.update(right.column_null_fraction)
        base_columns: dict[str, ColumnStats] = {}
        _collect_base_columns(plan.left, stats, base_columns)
        _collect_base_columns(plan.right, stats, base_columns)
        selectivity = _predicate_selectivity(plan.on, all_ndv, all_nulls, base_columns)
        # Equality joins use the usual max(NDV) denominator. For predicates
        # absent from statistics, the conservative fallback is 10%.
        rows = _rows(left.row_count * right.row_count * selectivity)
        build_bytes = min(left.row_count * left.row_width, right.row_count * right.row_width)
        cpu = left.cpu_cost + right.cpu_cost + left.row_count + right.row_count + rows
        memory = max(left.memory_bytes, right.memory_bytes, build_bytes)
        ndv = {name: min(value, rows) if rows else 1.0 for name, value in all_ndv.items()}
        nulls = dict(all_nulls)
        return PlanEstimate(rows, cpu, memory, cpu + memory / 1024.0, left.row_width + right.row_width, ndv, nulls)

    raise TypeError(f"unsupported plan node: {type(plan).__name__}")


def _collect_base_columns(plan: Plan, stats: StatsCatalog, into: dict[str, ColumnStats]) -> None:
    if isinstance(plan, Scan):
        table = stats.tables.get(plan.table)
        if table is None:
            return
        alias = plan.table if plan.alias is None else plan.alias
        for column in plan.columns:
            item = table.columns.get(column.name)
            if item is not None:
                into[f"{alias}.{column.name}"] = item
        return
    if isinstance(plan, (Filter, Project, Aggregate)):
        _collect_base_columns(plan.child, stats, into)
        return
    if isinstance(plan, Join):
        _collect_base_columns(plan.left, stats, into)
        _collect_base_columns(plan.right, stats, into)


def _flatten_and(expression: Any) -> list[Any]:
    if isinstance(expression, BoolOp) and expression.op.lower() in ("and", "&&"):
        result: list[Any] = []
        for term in expression.terms:
            result.extend(_flatten_and(term))
        return result
    return [expression]


def _schema_names(plan: Plan) -> set[str]:
    return {column.name for column in infer_schema(plan)}


def _combine_predicates(expressions: Iterable[Any]) -> Any:
    terms = tuple(expressions)
    if not terms:
        return Compare("==", Literal(True), Literal(True))
    return _combine_and(terms)


def _rewrite_refs(expression: Any, replacements: Mapping[str, Any]) -> Any:
    """Substitute projected output names with their defining expressions."""
    if isinstance(expression, Ref):
        return replacements.get(expression.name, expression)
    if isinstance(expression, Compare):
        return Compare(
            expression.op,
            _rewrite_refs(expression.left, replacements),
            _rewrite_refs(expression.right, replacements),
        )
    if isinstance(expression, BoolOp):
        return BoolOp(
            expression.op,
            tuple(_rewrite_refs(term, replacements) for term in expression.terms),
        )
    return expression


def _push_term(plan: Plan, expression: Any) -> Plan:
    """Place a predicate at its lowest safe point in an inner-join tree."""
    if isinstance(plan, Join):
        references = _refs(expression)
        left_names, right_names = _schema_names(plan.left), _schema_names(plan.right)
        if references and references <= left_names:
            return Join(_push_term(plan.left, expression), plan.right, plan.on)
        if references and references <= right_names:
            return Join(plan.left, _push_term(plan.right, expression), plan.on)
    if isinstance(plan, Filter):
        merged = Filter(plan.child, _combine_predicates((*_flatten_and(plan.predicate), expression)))
        pushed, _ = _pushdown(merged)
        return pushed
    pushed, _ = _pushdown(Filter(plan, expression))
    return pushed


def _pushdown(plan: Plan) -> tuple[Plan, bool]:
    changed = False
    if isinstance(plan, Scan):
        return plan, False
    if isinstance(plan, Filter):
        child, child_changed = _pushdown(plan.child)
        changed |= child_changed
        if isinstance(child, Filter) and isinstance(child.child, Join):
            combined = _combine_predicates((*_flatten_and(child.predicate), *_flatten_and(plan.predicate)))
            pushed, _ = _pushdown(Filter(child.child, combined))
            return pushed, True
        if isinstance(child, Join):
            left_names, right_names = _schema_names(child.left), _schema_names(child.right)
            left_terms: list[Any] = []
            right_terms: list[Any] = []
            remaining: list[Any] = []
            for term in _flatten_and(plan.predicate):
                refs = _refs(term)
                if refs and refs <= left_names:
                    left_terms.append(term)
                elif refs and refs <= right_names:
                    right_terms.append(term)
                else:
                    remaining.append(term)
            left, right = child.left, child.right
            for term in left_terms:
                left = _push_term(left, term)
            for term in right_terms:
                right = _push_term(right, term)
            changed |= bool(left_terms or right_terms)
            if remaining:
                # For an inner join, a cross-input filter is equivalent to an
                # additional ON conjunct. Keeping it there lets join ordering
                # cost the predicate at the first point its inputs are present.
                predicates = (*_flatten_and(child.on), *remaining)
                return Join(left, right, _combine_predicates(predicates)), True
            return Join(left, right, child.on), changed
        if isinstance(child, Filter):
            merged = Filter(
                child.child,
                _combine_predicates((*_flatten_and(child.predicate), *_flatten_and(plan.predicate))),
            )
            pushed, _ = _pushdown(merged)
            return pushed, True
        if isinstance(child, Project):
            replacements = dict(child.expressions)
            refs = _refs(plan.predicate)
            if refs <= replacements.keys():
                predicate = _rewrite_refs(plan.predicate, replacements)
                pushed_child, _ = _pushdown(Filter(child.child, predicate))
                return Project(pushed_child, child.expressions), True
        return Filter(child, plan.predicate), changed
    if isinstance(plan, Project):
        child, changed = _pushdown(plan.child)
        return Project(child, plan.expressions), changed
    if isinstance(plan, Aggregate):
        child, changed = _pushdown(plan.child)
        return Aggregate(child, plan.group_by, plan.aggregates), changed
    if isinstance(plan, Join):
        left, left_changed = _pushdown(plan.left)
        right, right_changed = _pushdown(plan.right)
        left_names, right_names = _schema_names(left), _schema_names(right)
        left_terms: list[Any] = []
        right_terms: list[Any] = []
        remain: list[Any] = []
        for term in _flatten_and(plan.on):
            refs = _refs(term)
            if refs and refs <= left_names:
                left_terms.append(term)
            elif refs and refs <= right_names:
                right_terms.append(term)
            else:
                remain.append(term)
        for term in left_terms:
            left = _push_term(left, term)
        for term in right_terms:
            right = _push_term(right, term)
        changed = left_changed or right_changed or bool(left_terms or right_terms)
        return Join(left, right, _combine_predicates(remain)), changed
    raise TypeError(f"unsupported plan node: {type(plan).__name__}")


def _prune(plan: Plan, required: set[str] | None = None) -> tuple[Plan, bool]:
    """Remove scan columns hidden by projections while retaining all dependencies."""
    names = _schema_names(plan)
    needed = names if required is None else (names & required)
    if isinstance(plan, Scan):
        alias = plan.table if plan.alias is None else plan.alias
        kept = tuple(column for column in plan.columns if f"{alias}.{column.name}" in needed)
        if not kept and plan.columns:
            # A zero-column scan still carries row multiplicity; it is valid.
            pass
        return Scan(plan.table, kept, plan.alias), kept != plan.columns
    if isinstance(plan, Project):
        outputs = [(name, expr) for name, expr in plan.expressions if name in needed]
        child_required: set[str] = set()
        for _, expression in outputs:
            child_required |= _refs(expression)
        child, changed = _prune(plan.child, child_required)
        expressions = tuple(outputs)
        return Project(child, expressions), changed or expressions != plan.expressions
    if isinstance(plan, Filter):
        child_required = needed | _refs(plan.predicate)
        child, changed = _prune(plan.child, child_required)
        return Filter(child, plan.predicate), changed
    if isinstance(plan, Join):
        left_names, right_names = _schema_names(plan.left), _schema_names(plan.right)
        refs = _refs(plan.on)
        left_required = (needed & left_names) | (refs & left_names)
        right_required = (needed & right_names) | (refs & right_names)
        left, left_changed = _prune(plan.left, left_required)
        right, right_changed = _prune(plan.right, right_required)
        return Join(left, right, plan.on), left_changed or right_changed
    if isinstance(plan, Aggregate):
        # Keep every group key: dropping an unused key would collapse duplicate
        # projected rows and change bag semantics. Unreferenced aggregate
        # outputs can safely be removed.
        aggregates = tuple((name, call) for name, call in plan.aggregates if name in needed)
        child_required = set(plan.group_by)
        for _, call in aggregates:
            if call.expr is not None:
                child_required |= _refs(call.expr)
        child, changed = _prune(plan.child, child_required)
        return Aggregate(child, plan.group_by, aggregates), changed or aggregates != plan.aggregates
    raise TypeError(f"unsupported plan node: {type(plan).__name__}")


def _flatten_joins(plan: Plan, leaves: list[Plan], predicates: list[Any]) -> None:
    if isinstance(plan, Join):
        _flatten_joins(plan.left, leaves, predicates)
        _flatten_joins(plan.right, leaves, predicates)
        predicates.extend(
            term
            for term in _flatten_and(plan.on)
            if not (
                isinstance(term, Compare)
                and term.op == "=="
                and isinstance(term.left, Literal)
                and isinstance(term.right, Literal)
                and term.left.value is True
                and term.right.value is True
            )
        )
    else:
        leaves.append(plan)


def _plan_key(plan: Plan) -> tuple[Any, ...]:
    """Stable structural tie breaker independent of object identity."""
    if isinstance(plan, Scan):
        return (
            "scan",
            plan.table,
            plan.table if plan.alias is None else plan.alias,
            tuple(c.name for c in plan.columns),
        )
    if isinstance(plan, Filter):
        return ("filter", _plan_key(plan.child), repr(plan.predicate))
    if isinstance(plan, Project):
        return ("project", _plan_key(plan.child), tuple((name, repr(expr)) for name, expr in plan.expressions))
    if isinstance(plan, Aggregate):
        return ("aggregate", _plan_key(plan.child), plan.group_by, tuple((name, repr(call)) for name, call in plan.aggregates))
    if isinstance(plan, Join):
        return ("join", _plan_key(plan.left), _plan_key(plan.right), repr(plan.on))
    return (type(plan).__name__, repr(plan))


def _join_order(plan: Plan, stats: StatsCatalog, max_dp_relations: int) -> tuple[Plan, int, bool]:
    leaves: list[Plan] = []
    predicates: list[Any] = []
    _flatten_joins(plan, leaves, predicates)
    if len(leaves) < 3:
        return plan, 0, False

    # Each column reference belongs to exactly one leaf in a validated plan.
    owner: dict[str, int] = {}
    for index, leaf in enumerate(leaves):
        for name in _schema_names(leaf):
            if name in owner:
                return plan, 0, False
            owner[name] = index
    pred_owners: list[set[int]] = []
    for predicate in predicates:
        refs = _refs(predicate)
        if not refs:
            # A constant ON condition can affect every combination; keep it in
            # the original tree rather than inventing a placement.
            return plan, 0, False
        if not refs <= owner.keys():
            return plan, 0, False
        pred_owners.append({owner[ref] for ref in refs})

    search_states = 0
    count = len(leaves)
    if count <= max_dp_relations:
        best: dict[frozenset[int], tuple[Plan, PlanEstimate]] = {}
        for index, leaf in enumerate(leaves):
            best[frozenset((index,))] = (leaf, estimate(leaf, stats))
        all_indexes = frozenset(range(count))
        for size in range(2, count + 1):
            for combo in combinations(range(count), size):
                whole = frozenset(combo)
                pivot = min(whole)
                best_candidate: tuple[Plan, PlanEstimate] | None = None
                # Enumerate each unordered partition once by requiring pivot in
                # the left side. For a non-connected graph, intermediate joins
                # are explicit cross joins with a true predicate.
                rest = whole - {pivot}
                for extra_size in range(0, len(rest) + 1):
                    for extra in combinations(sorted(rest), extra_size):
                        left_set = frozenset((pivot, *extra))
                        right_set = whole - left_set
                        if not right_set or left_set not in best or right_set not in best:
                            continue
                        left_plan, _ = best[left_set]
                        right_plan, _ = best[right_set]
                        pred_terms: list[Any] = []
                        for predicate, owners in zip(predicates, pred_owners):
                            if owners <= whole and owners & left_set and owners & right_set:
                                pred_terms.append(predicate)
                        candidate = Join(left_plan, right_plan, _combine_predicates(pred_terms))
                        candidate_estimate = estimate(candidate, stats)
                        search_states += 1
                        if best_candidate is None or (
                            candidate_estimate.total_cost,
                            candidate_estimate.memory_bytes,
                            _plan_key(candidate),
                        ) < (
                            best_candidate[1].total_cost,
                            best_candidate[1].memory_bytes,
                            _plan_key(best_candidate[0]),
                        ):
                            best_candidate = (candidate, candidate_estimate)
                if best_candidate is not None:
                    best[whole] = best_candidate
        final = best.get(all_indexes)
        return (final[0], search_states, True) if final else (plan, search_states, False)

    # Bounded deterministic greedy fallback. At each step, choose the next
    # relation yielding the lowest cumulative estimated cost.
    current_indexes = {0}
    current_plan = leaves[0]
    remaining = set(range(1, count))
    while remaining:
        best_candidate = None
        for index in sorted(remaining):
            right = leaves[index]
            union = current_indexes | {index}
            terms = [
                predicate
                for predicate, owners in zip(predicates, pred_owners)
                if owners <= union and owners & current_indexes and index in owners
            ]
            candidate = Join(current_plan, right, _combine_predicates(terms))
            candidate_estimate = estimate(candidate, stats)
            search_states += 1
            key = (candidate_estimate.total_cost, candidate_estimate.memory_bytes, _plan_key(candidate))
            if best_candidate is None or key < best_candidate[0]:
                best_candidate = (key, index, candidate)
        assert best_candidate is not None
        _, chosen, current_plan = best_candidate
        current_indexes.add(chosen)
        remaining.remove(chosen)
    return current_plan, search_states, True


def _reorder_tree(plan: Plan, stats: StatsCatalog, max_dp_relations: int) -> tuple[Plan, int, bool]:
    """Run join ordering bottom-up through projection/filter/aggregate wrappers."""
    if isinstance(plan, Scan):
        return plan, 0, False
    if isinstance(plan, Filter):
        child, states, changed = _reorder_tree(plan.child, stats, max_dp_relations)
        return Filter(child, plan.predicate), states, changed
    if isinstance(plan, Project):
        child, states, changed = _reorder_tree(plan.child, stats, max_dp_relations)
        return Project(child, plan.expressions), states, changed
    if isinstance(plan, Aggregate):
        child, states, changed = _reorder_tree(plan.child, stats, max_dp_relations)
        return Aggregate(child, plan.group_by, plan.aggregates), states, changed
    if isinstance(plan, Join):
        left, left_states, left_changed = _reorder_tree(plan.left, stats, max_dp_relations)
        right, right_states, right_changed = _reorder_tree(plan.right, stats, max_dp_relations)
        rebuilt = Join(left, right, plan.on)
        reordered, states, did_reorder = _join_order(rebuilt, stats, max_dp_relations)
        changed = left_changed or right_changed or did_reorder
        return reordered, left_states + right_states + states, changed
    raise TypeError(f"unsupported plan node: {type(plan).__name__}")


def optimize(plan: Plan, stats: StatsCatalog, max_dp_relations: int = 8) -> OptimizationResult:
    """Apply semantic rules and choose a costed inner-join order.

    Dynamic programming is capped by ``max_dp_relations``. Larger joins use a
    deterministic greedy extension search so optimizer work remains bounded.
    """
    validate_plan(plan)
    if max_dp_relations < 2:
        raise ValueError("max_dp_relations must be at least 2")
    before = estimate(plan, stats)
    original_schema = infer_schema(plan)
    rules: list[str] = []

    optimized, pushed = _pushdown(plan)
    if pushed:
        rules.append("predicate_pushdown")

    before_order_key = _plan_key(optimized)
    optimized, search_states, reordered = _reorder_tree(optimized, stats, max_dp_relations)
    if reordered and _plan_key(optimized) != before_order_key:
        rules.append("cost_based_join_order")

    # Reordering joins changes physical field order. A schema-restoring
    # projection keeps the externally visible typed plan shape deterministic.
    optimized_schema = infer_schema(optimized)
    if tuple(column.name for column in optimized_schema) != tuple(column.name for column in original_schema):
        optimized = Project(optimized, tuple((column.name, Ref(column.name)) for column in original_schema))

    optimized, pruned = _prune(optimized)
    if pruned:
        rules.append("projection_pruning")

    validate_plan(optimized)
    after = estimate(optimized, stats)
    return OptimizationResult(optimized, before, after, tuple(rules), search_states)


def format_plan(plan: Plan, stats: StatsCatalog | None = None, indent: int = 0) -> str:
    """Render a stable, compact plan tree with optional cardinality and cost."""
    prefix = " " * indent
    try:
        estimate_suffix = ""
        if stats is not None:
            item = estimate(plan, stats)
            estimate_suffix = f" [rows={item.row_count:.3g}, cost={item.total_cost:.3g}, mem={item.memory_bytes:.3g}B]"
    except (KeyError, ValueError):
        estimate_suffix = ""
    if isinstance(plan, Scan):
        alias = plan.table if plan.alias is None else plan.alias
        return f"{prefix}Scan(table={plan.table}, alias={alias}, columns={[column.name for column in plan.columns]}){estimate_suffix}"
    if isinstance(plan, Filter):
        return f"{prefix}Filter({plan.predicate!r}){estimate_suffix}\n{format_plan(plan.child, stats, indent + 2)}"
    if isinstance(plan, Project):
        return f"{prefix}Project({[(name, repr(expr)) for name, expr in plan.expressions]!r}){estimate_suffix}\n{format_plan(plan.child, stats, indent + 2)}"
    if isinstance(plan, Aggregate):
        return f"{prefix}Aggregate(group_by={plan.group_by!r}, aggregates={plan.aggregates!r}){estimate_suffix}\n{format_plan(plan.child, stats, indent + 2)}"
    if isinstance(plan, Join):
        return (
            f"{prefix}HashJoin(on={plan.on!r}){estimate_suffix}\n"
            f"{format_plan(plan.left, stats, indent + 2)}\n"
            f"{format_plan(plan.right, stats, indent + 2)}"
        )
    return f"{prefix}{type(plan).__name__}{estimate_suffix}"
