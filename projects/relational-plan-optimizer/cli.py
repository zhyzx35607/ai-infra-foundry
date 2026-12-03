#!/usr/bin/env python3
"""Small deterministic demos for the relational optimizer."""

from __future__ import annotations

import argparse
from collections import Counter
from dataclasses import asdict, is_dataclass
import json
import random
import sys
from typing import Any, TextIO

from relational_optimizer.executor import execute
from relational_optimizer.ir import (
    Column,
    Compare,
    Join,
    Literal,
    Project,
    Ref,
    Scan,
    Filter,
)
from relational_optimizer.optimizer import (
    ColumnStats,
    StatsCatalog,
    TableStats,
    estimate,
    optimize,
)


def build_fixture(name: str, seed: int = 83) -> tuple[Any, StatsCatalog, dict[str, list[dict[str, Any]]]]:
    """Return a reproducible three-way join with a deliberately bad left-deep order.

    Both fixtures have a low-cardinality ``x`` join and a unique ``y`` join.
    The input tree performs the low-cardinality join first, creating a large
    intermediate.  The optimizer can start with ``b ⋈ c`` and join that small
    result to ``a``.  The skewed case makes the actual x-frequency distribution
    non-uniform while keeping the same useful distinct-count statistics.
    """
    if name not in {"balanced", "skewed"}:
        raise ValueError(f"unknown fixture {name!r}")

    rng = random.Random(seed + (0 if name == "balanced" else 10_000))
    count = 40 if name == "balanced" else 48
    buckets = 5 if name == "balanced" else 6

    def values() -> list[int]:
        if name == "balanced":
            return [index % buckets for index in range(count)]
        # Keep every key present, but put most rows on one heavy hitter.
        result = [0] * (count * 3 // 4)
        result.extend(1 + (index % (buckets - 1)) for index in range(count - len(result)))
        rng.shuffle(result)
        return result

    a_x = values()
    b_x = values()
    b_y = list(range(count))
    c_y = list(range(count))
    rng.shuffle(b_y)
    rng.shuffle(c_y)
    tables = {
        "a": [{"x": value, "unused_a": index} for index, value in enumerate(a_x)],
        "b": [
            {"x": value, "y": value_y, "unused_b": index}
            for index, (value, value_y) in enumerate(zip(b_x, b_y))
        ],
        "c": [{"y": value, "unused_c": f"payload-{index}"} for index, value in enumerate(c_y)],
    }
    ndv_x = float(buckets)
    def frequencies(items: list[int]) -> dict[int, float]:
        counts = Counter(items)
        return {value: count / len(items) for value, count in counts.items()}

    a_x_frequencies = frequencies(a_x) if name == "skewed" else {}
    b_x_frequencies = frequencies(b_x) if name == "skewed" else {}
    stats = StatsCatalog(
        {
            "a": TableStats(
                count,
                {
                    "x": ColumnStats(
                        ndv_x,
                        min_value=0,
                        max_value=buckets - 1,
                        value_frequencies=a_x_frequencies,
                    ),
                    "unused_a": ColumnStats(float(count)),
                },
                row_width=16,
            ),
            "b": TableStats(
                count,
                {
                    "x": ColumnStats(
                        ndv_x,
                        min_value=0,
                        max_value=buckets - 1,
                        value_frequencies=b_x_frequencies,
                    ),
                    "y": ColumnStats(float(count), min_value=0, max_value=count - 1),
                    "unused_b": ColumnStats(float(count)),
                },
                row_width=24,
            ),
            "c": TableStats(
                count,
                {
                    "y": ColumnStats(float(count), min_value=0, max_value=count - 1),
                    "unused_c": ColumnStats(float(count)),
                },
                row_width=16,
            ),
        }
    )

    a = Scan("a", (Column("x", "int"), Column("unused_a", "int")), alias="a")
    b = Scan(
        "b",
        (Column("x", "int"), Column("y", "int"), Column("unused_b", "int")),
        alias="b",
    )
    c = Scan("c", (Column("y", "int"), Column("unused_c", "str")), alias="c")
    first = Join(a, b, Compare("==", Ref("a.x"), Ref("b.x")))
    second = Join(first, c, Compare("==", Ref("b.y"), Ref("c.y")))
    # The harmless range predicate exercises pushdown; the projection allows
    # pruning x columns and c.y after the joins.
    filtered = Filter(second, Compare(">=", Ref("a.x"), Literal(0, "int")))
    plan = Project(filtered, (("join_key", Ref("a.x")), ("token", Ref("b.y"))))
    return plan, stats, tables


def _format_plan(plan: Any, indent: int = 0) -> str:
    pad = " " * indent
    if isinstance(plan, Scan):
        alias = plan.table if plan.alias is None else plan.alias
        columns = ", ".join(f"{column.name}:{column.dtype}" for column in plan.columns)
        return f"{pad}Scan[{plan.table} AS {alias}] ({columns})"
    if isinstance(plan, Filter):
        return f"{pad}Filter[{plan.predicate!r}]\n{_format_plan(plan.child, indent + 2)}"
    if isinstance(plan, Project):
        return f"{pad}Project[{plan.expressions!r}]\n{_format_plan(plan.child, indent + 2)}"
    if isinstance(plan, Join):
        return (
            f"{pad}HashJoin[{plan.on!r}]\n"
            f"{_format_plan(plan.left, indent + 2)}\n"
            f"{_format_plan(plan.right, indent + 2)}"
        )
    return f"{pad}{plan!r}"


def join_order(plan: Any) -> str:
    """Render the join tree independent of filter/project wrappers."""
    if isinstance(plan, (Filter, Project)):
        return join_order(plan.child)
    if isinstance(plan, Join):
        return f"({join_order(plan.left)} ⋈ {join_order(plan.right)})"
    if isinstance(plan, Scan):
        return plan.table if plan.alias is None else plan.alias
    return type(plan).__name__


def _cost_dict(plan: Any, stats: StatsCatalog) -> dict[str, float]:
    result = estimate(plan, stats)
    return {
        "rows": float(result.row_count),
        "cpu_cost": float(result.cpu_cost),
        "memory_bytes": float(result.memory_bytes),
        "total_cost": float(result.total_cost),
    }


def _counter_dict(counters: Any) -> dict[str, Any]:
    if is_dataclass(counters):
        return asdict(counters)
    if isinstance(counters, dict):
        return dict(counters)
    if hasattr(counters, "__dict__"):
        return vars(counters)
    return {"value": repr(counters)}


def _row_multiset(rows: list[dict[str, Any]]) -> Counter[tuple[tuple[str, Any], ...]]:
    return Counter(tuple(sorted(row.items())) for row in rows)


def explain(name: str = "balanced", seed: int = 83, stream: TextIO = sys.stdout) -> bool:
    plan, stats, tables = build_fixture(name, seed)
    optimized = optimize(plan, stats)
    before = execute(plan, tables)
    after = execute(optimized.plan, tables)
    equivalent = _row_multiset(before.rows) == _row_multiset(after.rows)

    print(f"fixture: {name}; seed: {seed}", file=stream)
    print("before plan:", file=stream)
    print(_format_plan(plan), file=stream)
    print("before estimate:", json.dumps(_cost_dict(plan, stats), sort_keys=True), file=stream)
    print("before execution counters:", json.dumps(_counter_dict(before.counters), sort_keys=True), file=stream)
    print("after plan:", file=stream)
    print(_format_plan(optimized.plan), file=stream)
    print("after estimate:", json.dumps(_cost_dict(optimized.plan, stats), sort_keys=True), file=stream)
    print("after execution counters:", json.dumps(_counter_dict(after.counters), sort_keys=True), file=stream)
    print(f"rules: {', '.join(optimized.rules) if optimized.rules else '(none)'}", file=stream)
    print(f"result rows: {len(after.rows)}; equivalent: {str(equivalent).lower()}", file=stream)
    return equivalent


def benchmark(seed: int = 83, stream: TextIO = sys.stdout) -> bool:
    all_passed = True
    for name in ("balanced", "skewed"):
        plan, stats, tables = build_fixture(name, seed)
        result = optimize(plan, stats)
        original_cost = float(result.before.total_cost)
        optimized_cost = float(result.after.total_cost)
        before = execute(plan, tables)
        after = execute(result.plan, tables)
        equivalent = _row_multiset(before.rows) == _row_multiset(after.rows)
        reduced = optimized_cost < original_cost
        reordered = join_order(result.plan) != join_order(plan)
        passed = reduced and equivalent and reordered
        all_passed = all_passed and passed
        print(
            f"{name}: cost {original_cost:.3f} -> {optimized_cost:.3f}; "
            f"join_order={join_order(plan)} -> {join_order(result.plan)}; "
            f"reordered={str(reordered).lower()}; reduced={str(reduced).lower()}; rows={len(after.rows)}; "
            f"equivalent={str(equivalent).lower()}; states={result.search_states}",
            file=stream,
        )
        if not passed:
            print("selected plan:", file=stream)
            print(_format_plan(result.plan), file=stream)
    return all_passed


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="command", required=True)
    benchmark_parser = subparsers.add_parser("benchmark", help="compare estimated costs on fixed fixtures")
    benchmark_parser.add_argument("--seed", type=int, default=83)
    explain_parser = subparsers.add_parser("explain", help="show plans, estimates, and execution counters")
    explain_parser.add_argument("--fixture", choices=("balanced", "skewed"), default="balanced")
    explain_parser.add_argument("--seed", type=int, default=83)
    args = parser.parse_args(argv)
    if args.command == "benchmark":
        return 0 if benchmark(args.seed) else 1
    return 0 if explain(args.fixture, args.seed) else 1


if __name__ == "__main__":
    raise SystemExit(main())
