"""Command-line interface for asyncio leak analysis."""

from __future__ import annotations

import argparse
import json
import sys

from .analyzer import AnalysisError, analyze_jsonl
from .synthetic import write_trace


def parser() -> argparse.ArgumentParser:
    result = argparse.ArgumentParser(prog="asyncio-leak-auditor")
    commands = result.add_subparsers(dest="command", required=True)
    analyze = commands.add_parser("analyze", help="analyze a JSONL lifecycle trace")
    analyze.add_argument("trace", nargs="?", default="-", help="input file, or - for stdin")
    analyze.add_argument("--max-events", type=int, default=1_000_000)
    analyze.add_argument("--max-line-bytes", type=int, default=1_048_576)
    commands.add_parser("generate", help="write a deterministic synthetic trace")
    generate = commands.choices["generate"]
    generate.add_argument("scenario", choices=("clean", "leak", "cancellation", "exception"))
    return result


def main(argv: list[str] | None = None) -> int:
    args = parser().parse_args(argv)
    if args.command == "generate":
        write_trace(args.scenario, sys.stdout)
        return 0
    try:
        if args.trace == "-":
            report = analyze_jsonl(sys.stdin, max_events=args.max_events,
                                   max_line_bytes=args.max_line_bytes)
        else:
            with open(args.trace, encoding="utf-8") as stream:
                report = analyze_jsonl(stream, max_events=args.max_events,
                                       max_line_bytes=args.max_line_bytes)
    except (AnalysisError, OSError, ValueError) as exc:
        print(f"asyncio-leak-auditor: {exc}", file=sys.stderr)
        return 2
    json.dump(report, sys.stdout, indent=2, sort_keys=True)
    sys.stdout.write("\n")
    return 1 if report["diagnostics"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
