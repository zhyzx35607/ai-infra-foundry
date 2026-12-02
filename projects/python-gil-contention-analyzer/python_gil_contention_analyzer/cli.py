"""Command-line interface for GIL trace analysis."""

from __future__ import annotations

import argparse
import json
import sys
from collections.abc import Sequence
from pathlib import Path

from .analyzer import analyze
from .parser import parse_jsonl


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Analyze Python thread/GIL JSONL traces")
    parser.add_argument("trace", nargs="?", default="-", help="trace JSONL file, or - for stdin")
    parser.add_argument("--max-bytes", type=int, default=16 * 1024 * 1024)
    parser.add_argument("--max-events", type=int, default=1_000_000)
    parser.add_argument("--timeline", type=Path, help="write per-thread interval JSONL")
    args = parser.parse_args(argv)
    try:
        if args.trace == "-":
            parsed = parse_jsonl(sys.stdin.buffer, max_bytes=args.max_bytes, max_events=args.max_events)
        else:
            with open(args.trace, "rb") as source:
                parsed = parse_jsonl(source, max_bytes=args.max_bytes, max_events=args.max_events)
        report = analyze(parsed.events)
        report["diagnostics"] = parsed.diagnostics + report["diagnostics"]
        report["input"] = {"bytes_read": parsed.bytes_read, "events_read": len(parsed.events), "truncated": parsed.truncated}
        if args.timeline:
            with args.timeline.open("w", encoding="utf-8") as destination:
                for thread_id, intervals in report["timelines"].items():
                    for interval in intervals:
                        destination.write(json.dumps({"thread_id": int(thread_id), **interval}, sort_keys=True) + "\n")
        print(json.dumps(report, sort_keys=True))
        return 0
    except (OSError, ValueError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
