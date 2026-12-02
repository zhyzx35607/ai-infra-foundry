"""Command line interface for migration plans and deterministic benchmarks."""

from __future__ import annotations

import argparse
import json
import time
from pathlib import Path

from .planner import analyze


def _schema(sql: str) -> dict[str, set[str]]:
    plan = analyze(sql)
    schema: dict[str, set[str]] = {}
    for operation in plan["operations"]:
        table = operation["table"]
        schema.setdefault(table, set())
        if operation["kind"] == "column_add":
            schema[table].add(operation["detail"].split()[0])
    return schema


def compare(before: str, after: str) -> dict:
    old = _schema(before)
    new = _schema(after)
    changes = []
    for table in sorted(old.keys() | new.keys()):
        for column in sorted(new.get(table, set()) - old.get(table, set())):
            changes.append({"kind": "column_added", "table": table, "column": column})
        for column in sorted(old.get(table, set()) - new.get(table, set())):
            changes.append({"kind": "column_removed", "table": table, "column": column})
    return {"before_schema": {key: sorted(value) for key, value in sorted(old.items())},
            "after_schema": {key: sorted(value) for key, value in sorted(new.items())}, "schema_diff": changes}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Plan operational risks in bounded PostgreSQL DDL")
    parser.add_argument("migration", nargs="?", type=Path, help="SQL migration file, or stdin when omitted")
    parser.add_argument("--before", type=Path, help="baseline DDL used for schema comparison")
    parser.add_argument("--after", type=Path, help="target schema DDL used for schema comparison")
    parser.add_argument("--benchmark", action="store_true", help="benchmark parsing and analysis deterministically")
    parser.add_argument("--iterations", type=int, default=100)
    args = parser.parse_args(argv)
    if args.benchmark:
        if args.iterations < 1:
            parser.error("--iterations must be positive")
        fixture = Path(__file__).parents[1] / "fixtures" / "risky.sql"
        sample = fixture.read_text(encoding="utf-8")
        batch = ";\n".join([sample.rstrip(";\n")] * 100)
        started = time.perf_counter()
        operation_count = finding_count = 0
        for _ in range(args.iterations):
            result = analyze(batch)
            operation_count = result["summary"]["operation_count"]
            finding_count = result["summary"]["finding_count"]
        elapsed = time.perf_counter() - started
        print(json.dumps({"iterations": args.iterations, "statements_per_batch": 100,
                          "operations_per_batch": operation_count, "findings_per_batch": finding_count,
                          "elapsed_seconds": round(elapsed, 6), "ruleset": "postgresql-14-16-v1"}, sort_keys=True))
        return 0
    source = args.migration.read_text(encoding="utf-8") if args.migration else __import__("sys").stdin.read()
    result = analyze(source)
    if args.before and args.after:
        result["comparison"] = compare(args.before.read_text(encoding="utf-8"), args.after.read_text(encoding="utf-8"))
    print(json.dumps(result, sort_keys=True, indent=2))
    return 1 if result["findings"] else 0
