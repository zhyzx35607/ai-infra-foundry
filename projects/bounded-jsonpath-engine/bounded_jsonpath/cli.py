"""Command line interface for bounded JSONPath JSONL extraction."""

from __future__ import annotations

import argparse
import json
import sys
from collections.abc import Iterable
from pathlib import Path
from typing import TextIO

from .engine import compile_query, evaluate, explain


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="bounded-jsonpath",
        description="Evaluate a bounded JSONPath query against each JSONL record.",
    )
    parser.add_argument("--query", required=True, help="JSONPath subset expression")
    parser.add_argument("--input", "-i", type=Path, help="JSONL input file (default: stdin)")
    parser.add_argument("--explain", action="store_true", help="print compiled operations and budgets")
    parser.add_argument("--max-depth", type=int, default=128, help="maximum visited JSON nesting depth")
    parser.add_argument("--max-results", type=int, default=10000, help="maximum matches per record")
    parser.add_argument("--max-filter-steps", type=int, default=100000, help="maximum filter evaluations per record")
    return parser


def _records(stream: TextIO) -> Iterable[tuple[int, str]]:
    for line_number, line in enumerate(stream, 1):
        if line.strip():
            yield line_number, line


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    limits = {
        "max_depth": args.max_depth,
        "max_results": args.max_results,
        "max_filter_steps": args.max_filter_steps,
    }
    try:
        compiled = compile_query(args.query, limits=limits)
        if args.explain:
            print(json.dumps(explain(compiled, limits=limits), ensure_ascii=False, sort_keys=True))
            return 0
    except (ValueError, TypeError, RuntimeError, OSError) as exc:
        print(json.dumps({"error": str(exc), "type": type(exc).__name__}, ensure_ascii=False), file=sys.stderr)
        return 2

    stream: TextIO
    if args.input:
        try:
            stream = args.input.open(encoding="utf-8")
        except OSError as exc:
            print(f"bounded-jsonpath: {exc}", file=sys.stderr)
            return 2
    else:
        stream = sys.stdin

    had_error = False
    try:
        for line_number, line in _records(stream):
            try:
                document = json.loads(line)
                matches = evaluate(compiled, document, limits=limits)
                result = {"line": line_number, "matches": matches}
            except (ValueError, TypeError, RuntimeError, json.JSONDecodeError) as exc:
                had_error = True
                result = {
                    "line": line_number,
                    "error": str(exc),
                    "type": type(exc).__name__,
                }
            print(json.dumps(result, ensure_ascii=False, separators=(",", ":")))
    finally:
        if args.input:
            stream.close()
    return 1 if had_error else 0
