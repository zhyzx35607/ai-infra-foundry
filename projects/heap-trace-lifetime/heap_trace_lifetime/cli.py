"""Command-line JSONL interface."""

from __future__ import annotations

import argparse
import json
import sys
from typing import TextIO

from .analyzer import AnalysisError, Analyzer, AnalyzerConfig


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Analyze allocation/free JSONL traces incrementally")
    parser.add_argument("trace", nargs="?", default="-", help="trace file, or - for stdin")
    parser.add_argument("--malformed", choices=("error", "skip"), default="error")
    parser.add_argument("--group-by", choices=("size", "stack", "tag"), default="size")
    parser.add_argument("--max-cohorts", type=int, default=256)
    return parser


def _events(stream: TextIO, analyzer: Analyzer) -> None:
    for line_number, line in enumerate(stream, 1):
        if not line.strip():
            continue
        try:
            event = json.loads(line)
        except json.JSONDecodeError as exc:
            if analyzer.config.malformed == "error":
                raise AnalysisError(f"line {line_number}: invalid JSON: {exc.msg}") from exc
            analyzer.events += 1
            analyzer.malformed_events += 1
            analyzer._diagnostic({"line": line_number, "message": f"invalid JSON: {exc.msg}"})
            continue
        analyzer.consume(event, line_number)


def main(argv: list[str] | None = None) -> int:
    parser = _parser()
    args = parser.parse_args(argv)
    try:
        config = AnalyzerConfig(args.malformed, args.group_by, args.max_cohorts)
        analyzer = Analyzer(config)
        if args.trace == "-":
            _events(sys.stdin, analyzer)
        else:
            with open(args.trace, encoding="utf-8") as stream:
                _events(stream, analyzer)
        print(json.dumps(analyzer.summary(), sort_keys=True))
    except (AnalysisError, OSError, ValueError) as exc:
        print(f"heap-trace-lifetime: {exc}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
