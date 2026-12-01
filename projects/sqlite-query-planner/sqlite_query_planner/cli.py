"""Command line interface for plan baselines, comparison, fixtures and benchmarks."""

from __future__ import annotations

import argparse
import json
import sqlite3
import sys
import time
from pathlib import Path
from typing import Any

from .compare import compare
from .planner import PlanNode, capture


def _nodes(value: Any) -> list[PlanNode]:
    return [PlanNode(**node) for node in value]


def _write(path: Path, record: dict[str, Any]) -> None:
    with path.open("a", encoding="utf-8") as stream:
        stream.write(json.dumps(record, sort_keys=True) + "\n")


def _read(path: Path) -> dict[str, Any]:
    with path.open(encoding="utf-8") as stream:
        lines = [line for line in stream if line.strip()]
    if not lines:
        raise ValueError(f"empty JSONL file: {path}")
    return json.loads(lines[-1])


def _fixture(path: Path, indexed: bool) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with sqlite3.connect(path) as db:
        db.executescript("DROP TABLE IF EXISTS events; CREATE TABLE events(id INTEGER PRIMARY KEY, category TEXT, payload TEXT);")
        db.executemany("INSERT INTO events(category,payload) VALUES (?,?)",
                       [(f"type-{i % 20}", f"payload-{i}") for i in range(5000)])
        db.execute("CREATE INDEX IF NOT EXISTS idx_events_category ON events(category)" if indexed
                   else "DROP INDEX IF EXISTS idx_events_category")
        db.execute("ANALYZE")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="sqlite-query-planner")
    commands = parser.add_subparsers(dest="command", required=True)
    baseline = commands.add_parser("baseline", help="capture an EQP record into JSONL")
    baseline.add_argument("database", type=Path)
    baseline.add_argument("query")
    baseline.add_argument("output", type=Path)
    compare_cmd = commands.add_parser("compare", help="compare a baseline record to a candidate database")
    compare_cmd.add_argument("baseline", type=Path)
    compare_cmd.add_argument("database", type=Path)
    compare_cmd.add_argument("query")
    compare_cmd.add_argument("--source", default="candidate")
    commands.add_parser("fixtures", help="create deterministic indexed and scan databases")
    bench = commands.add_parser("benchmark", help="measure bounded repeated plan capture")
    bench.add_argument("database", type=Path)
    bench.add_argument("--iterations", type=int, default=1000)
    args = parser.parse_args(argv)
    try:
        if args.command == "fixtures":
            root = Path(__file__).resolve().parent.parent / "fixtures"
            _fixture(root / "indexed.db", True)
            _fixture(root / "scan.db", False)
            print(root)
            return 0
        if args.command == "baseline":
            nodes = capture(args.database, args.query)
            record = {"schema": 1, "query": args.query, "plan": [n.to_dict() for n in nodes]}
            _write(args.output, record)
            print(json.dumps(record, sort_keys=True))
            return 0
        if args.command == "compare":
            record = _read(args.baseline)
            result = compare(_nodes(record["plan"]), capture(args.database, args.query), source=args.source)
            print(json.dumps(result, sort_keys=True))
            return 0 if result["equivalent"] else 1
        if args.iterations < 1 or args.iterations > 1_000_000:
            raise ValueError("iterations must be between 1 and 1000000")
        query = "SELECT * FROM events WHERE category='type-3'"
        started = time.perf_counter()
        for _ in range(args.iterations):
            capture(args.database, query)
        elapsed = time.perf_counter() - started
        print(json.dumps({"iterations": args.iterations, "seconds": elapsed,
                          "plans_per_second": args.iterations / elapsed}))
        return 0
    except (OSError, sqlite3.Error, ValueError, KeyError, TypeError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
