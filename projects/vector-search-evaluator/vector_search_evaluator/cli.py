"""Command-line interface for comparing ANN result JSONL files."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

from .engine import CandidateResult, Query, Vector, evaluate


def _jsonl(path: Path) -> list[dict[str, Any]]:
    records = []
    try:
        with path.open(encoding="utf-8") as source:
            for line_number, line in enumerate(source, start=1):
                if not line.strip():
                    continue
                try:
                    value = json.loads(line)
                except json.JSONDecodeError as exc:
                    raise ValueError(f"{path}:{line_number}: invalid JSON: {exc.msg}") from exc
                if not isinstance(value, dict):
                    raise TypeError(f"{path}:{line_number}: each JSONL record must be an object")
                records.append(value)
    except OSError as exc:
        raise ValueError(f"cannot read {path}: {exc}") from exc
    return records


def _load_inputs(vectors_path: Path, queries_path: Path) -> tuple[list[Vector], list[Query], int]:
    vector_rows = _jsonl(vectors_path)
    query_rows = _jsonl(queries_path)
    try:
        vectors = [Vector(row["id"], tuple(row["values"])) for row in vector_rows]
        queries = [Query(row["id"], tuple(row["values"])) for row in query_rows]
    except (KeyError, TypeError, ValueError) as exc:
        raise ValueError(f"invalid vector or query input: {exc}") from exc
    if not vectors:
        raise ValueError("vector input must contain at least one vector")
    dimension = len(vectors[0].values)
    return vectors, queries, dimension


def _load_results(path: Path) -> list[CandidateResult]:
    results = []
    for row in _jsonl(path):
        try:
            results.append(CandidateResult(row["query_id"], tuple(row["ids"]), row.get("latency_ms")))
        except (KeyError, TypeError, ValueError) as exc:
            raise ValueError(f"invalid result input {path}: {exc}") from exc
    return results


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Compare ANN results against exact vector search")
    parser.add_argument("--vectors", required=True, type=Path, help="JSONL objects with id and values")
    parser.add_argument("--queries", required=True, type=Path, help="JSONL objects with id and values")
    parser.add_argument("--results", required=True, nargs="+", type=Path, help="candidate result JSONL files")
    parser.add_argument("-k", type=int, required=True)
    parser.add_argument("--metric", choices=("euclidean", "squared_euclidean", "cosine", "dot"), default="euclidean")
    parser.add_argument("--dimension", type=int, help="expected dimension, defaults to vector dimension")
    parser.add_argument("--output", type=Path, help="write report JSON to this path")
    args = parser.parse_args(argv)
    try:
        vectors, queries, inferred_dimension = _load_inputs(args.vectors, args.queries)
        dimension = args.dimension or inferred_dimension
        reports = {}
        for path in args.results:
            reports[str(path)] = evaluate(vectors, queries, _load_results(path), args.k,
                                          args.metric, dimension).to_dict()
        output = json.dumps({"version": 1, "evaluations": reports}, indent=2, sort_keys=True) + "\n"
        if args.output:
            args.output.write_text(output, encoding="utf-8")
        else:
            sys.stdout.write(output)
    except (ValueError, TypeError) as exc:
        parser.error(str(exc))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
