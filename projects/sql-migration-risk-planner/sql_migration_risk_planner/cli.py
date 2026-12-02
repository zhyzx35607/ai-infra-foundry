"""Command line interface for migration plans and deterministic benchmarks."""

from __future__ import annotations

import argparse
import json
import re
import time
from pathlib import Path

from .planner import analyze, parse_ddl


def _schema(sql: str) -> dict:
    """Build the supported subset's normalized schema from parsed operations."""
    operations, _ = parse_ddl(sql)
    schema: dict[str, dict] = {}
    def table(name: str) -> dict:
        return schema.setdefault(name, {"columns": {}, "indexes": set(), "constraints": set()})
    for op in operations:
        target = table(op.table)
        if op.kind == "column_add":
            match = re.match(r'("(?:[^\"]|"")+"|[\w]+)\s+(.+)', op.detail)
            if match:
                target["columns"][match.group(1)] = " ".join(match.group(2).split())
        elif op.kind == "column_drop":
            target["columns"].pop(op.detail.split()[0], None)
        elif op.kind == "column_type":
            col, typ = op.detail.split(None, 1)
            if col in target["columns"]:
                target["columns"][col] = re.sub(r"\s+USING\s+.*$", "", typ, flags=re.I)
        elif op.kind in ("index_create", "index_create_concurrently"):
            target["indexes"].add(op.detail)
        elif op.kind == "constraint_add":
            target["constraints"].add(op.detail)
        elif op.kind == "constraint_drop":
            target["constraints"] = {item for item in target["constraints"] if not item.startswith(op.detail)}
    return schema


def compare(before: str, after: str) -> dict:
    old = _schema(before)
    new = _schema(after)
    changes = []
    for table in sorted(old.keys() | new.keys()):
        a, b = old.get(table, {"columns": {}, "indexes": set(), "constraints": set()}), new.get(table, {"columns": {}, "indexes": set(), "constraints": set()})
        for column in sorted(b["columns"].keys() - a["columns"].keys()):
            changes.append({"kind": "column_added", "table": table, "column": column})
        for column in sorted(a["columns"].keys() - b["columns"].keys()):
            changes.append({"kind": "column_removed", "table": table, "column": column})
        for column in sorted(a["columns"].keys() & b["columns"].keys()):
            if a["columns"][column] != b["columns"][column]:
                changes.append({"kind": "column_type_changed", "table": table, "column": column, "before": a["columns"][column], "after": b["columns"][column]})
        for category in ("indexes", "constraints"):
            for item in sorted(b[category] - a[category]): changes.append({"kind": ("index" if category == "indexes" else "constraint") + "_added", "table": table, "detail": item})
            for item in sorted(a[category] - b[category]): changes.append({"kind": ("index" if category == "indexes" else "constraint") + "_removed", "table": table, "detail": item})
    ordered = sorted(changes, key=lambda item: (item["table"], item["kind"], item.get("column", item.get("detail", ""))))
    phase_for = {"column_added": "expand", "index_added": "index_build", "constraint_added": "validate", "column_type_changed": "backfill_or_rewrite", "constraint_removed": "contract", "index_removed": "contract", "column_removed": "contract"}
    phases = [{"order": i, "name": phase_for[item["kind"]], "change": item} for i, item in enumerate(ordered, 1)]
    findings = [{"code": "SCHEMA_" + item["kind"].upper(), "severity": "high" if item["kind"] in ("column_removed", "column_type_changed", "constraint_removed", "index_removed") else "info", **item} for item in ordered]
    def serial(schema):
        return {name: {"columns": dict(sorted(value["columns"].items())), "indexes": sorted(value["indexes"]), "constraints": sorted(value["constraints"])} for name, value in sorted(schema.items())}
    return {"before_schema": serial(old), "after_schema": serial(new), "schema_diff": ordered, "phases": phases, "findings": findings}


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
