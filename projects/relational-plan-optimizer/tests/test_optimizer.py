from __future__ import annotations

from collections import Counter
from io import StringIO
from pathlib import Path
import subprocess
import sys

import pytest

PROJECT_ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT_ROOT))

from cli import benchmark, build_fixture, join_order  # noqa: E402
from relational_optimizer.executor import execute  # noqa: E402
from relational_optimizer.ir import (  # noqa: E402
    AggCall,
    Aggregate,
    Column,
    Compare,
    Filter,
    Join,
    Literal,
    Project,
    Ref,
    Scan,
    infer_schema,
    validate_plan,
)
from relational_optimizer.optimizer import (  # noqa: E402
    ColumnStats,
    StatsCatalog,
    TableStats,
    optimize,
)


def row_multiset(rows):
    return Counter(tuple(sorted(row.items())) for row in rows)


def walk_plan(plan):
    yield plan
    if isinstance(plan, (Filter, Project, Aggregate)):
        yield from walk_plan(plan.child)
    elif isinstance(plan, Join):
        yield from walk_plan(plan.left)
        yield from walk_plan(plan.right)


def test_ir_validates_types_and_reference_executor_aggregates():
    source = Scan("items", (Column("kind", "str"), Column("amount", "int")), alias="i")
    grouped = Aggregate(
        source,
        group_by=("i.kind",),
        aggregates=(("total", AggCall("sum", Ref("i.amount"))), ("count", AggCall("count"))),
    )
    assert [column.name for column in validate_plan(grouped)] == ["i.kind", "total", "count"]
    assert [column.name for column in infer_schema(grouped)] == ["i.kind", "total", "count"]
    result = execute(
        grouped,
        {"items": [{"kind": "x", "amount": 3}, {"kind": "x", "amount": 4}, {"kind": "y", "amount": 2}]},
    )
    assert row_multiset(result.rows) == Counter(
        {
            (("count", 2), ("i.kind", "x"), ("total", 7)): 1,
            (("count", 1), ("i.kind", "y"), ("total", 2)): 1,
        }
    )

    invalid = Filter(source, Ref("i.amount"))
    with pytest.raises((TypeError, ValueError)):
        validate_plan(invalid)
    with pytest.raises((TypeError, ValueError)):
        execute(invalid, {"items": []})


@pytest.mark.parametrize("fixture", ["balanced", "skewed"])
def test_optimized_generated_query_is_semantically_equivalent(fixture):
    plan, stats, tables = build_fixture(fixture, seed=83)
    if fixture == "skewed":
        assert stats.tables["a"].columns["x"].value_frequencies[0] > 0.5
    optimized = optimize(plan, stats)
    before = execute(plan, tables)
    after = execute(optimized.plan, tables)

    assert infer_schema(optimized.plan) == infer_schema(plan)
    assert row_multiset(after.rows) == row_multiset(before.rows)
    assert optimized.after.total_cost < optimized.before.total_cost
    assert join_order(optimized.plan) != join_order(plan)
    assert "predicate_pushdown" in optimized.rules
    assert "projection_pruning" in optimized.rules
    nodes = tuple(walk_plan(optimized.plan))
    filters = [node for node in nodes if isinstance(node, Filter)]
    scans = [node for node in nodes if isinstance(node, Scan)]
    assert any(isinstance(node.child, Scan) and node.child.alias == "a" for node in filters)
    assert sum(len(scan.columns) for scan in scans) < sum(
        len(scan.columns) for scan in walk_plan(plan) if isinstance(scan, Scan)
    )
    assert all(not column.name.startswith("unused_") for scan in scans for column in scan.columns)


def test_benchmark_reports_cost_reduction_for_both_fixtures():
    output = StringIO()
    assert benchmark(seed=83, stream=output)
    output = output.getvalue()
    assert "balanced: cost" in output
    assert "skewed: cost" in output
    assert output.count("reordered=true") == 2
    assert output.count("reduced=true") == 2
    assert output.count("equivalent=true") == 2


def test_explain_cli_output_is_deterministic_and_includes_costs_and_counters():
    command = [
        sys.executable,
        str(PROJECT_ROOT / "cli.py"),
        "explain",
        "--fixture",
        "skewed",
        "--seed",
        "83",
    ]
    runs = [
        subprocess.run(
            command,
            cwd=PROJECT_ROOT,
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        for _ in range(2)
    ]

    assert runs[0] == runs[1]
    assert "before estimate:" in runs[0]
    assert "after estimate:" in runs[0]
    assert "before execution counters:" in runs[0]
    assert "after execution counters:" in runs[0]
    assert "equivalent: true" in runs[0]


def test_join_above_dp_limit_uses_bounded_greedy_fallback():
    plan, stats, tables = build_fixture("balanced", seed=83)
    optimized = optimize(plan, stats, max_dp_relations=2)
    assert 0 < optimized.search_states <= 3
    assert row_multiset(execute(plan, tables).rows) == row_multiset(
        execute(optimized.plan, tables).rows
    )


def test_filter_pushes_through_projection_using_source_expression():
    source = Scan("items", (Column("score", "int"), Column("label", "str")), alias="i")
    projected = Project(
        source,
        (("score_alias", Ref("i.score")), ("label_alias", Ref("i.label"))),
    )
    plan = Filter(projected, Compare(">=", Ref("score_alias"), Literal(2, "int")))
    stats = StatsCatalog(
        {
            "items": TableStats(
                4,
                {
                    "score": ColumnStats(4, min_value=0, max_value=3),
                    "label": ColumnStats(2),
                },
                row_width=16,
            )
        }
    )
    tables = {
        "items": [
            {"score": 0, "label": "low"},
            {"score": 1, "label": "low"},
            {"score": 2, "label": "high"},
            {"score": 3, "label": "high"},
        ]
    }

    optimized = optimize(plan, stats)

    assert infer_schema(optimized.plan) == infer_schema(plan)
    assert isinstance(optimized.plan, Project)
    assert isinstance(optimized.plan.child, Filter)
    assert isinstance(optimized.plan.child.child, Scan)
    assert row_multiset(execute(optimized.plan, tables).rows) == row_multiset(
        execute(plan, tables).rows
    )
