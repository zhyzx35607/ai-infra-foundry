"""CLI for static async lock analysis."""

from __future__ import annotations

import argparse
import json
import sys

from .analyzer import analyze_paths


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="async-lock-analyzer")
    parser.add_argument("paths", nargs="+", help="Python files or directories")
    parser.add_argument("--exclude", action="append", default=[], help="exclude paths containing this text")
    parser.add_argument("--max-files", type=int, default=500)
    parser.add_argument("--max-bytes", type=int, default=2_000_000)
    parser.add_argument("--format", choices=("json", "text"), default="text")
    args = parser.parse_args(argv)
    try:
        report = analyze_paths(args.paths, max_files=args.max_files, max_bytes=args.max_bytes,
                               exclusions=tuple(args.exclude))
    except (OSError, ValueError) as exc:
        print(f"async-lock-analyzer: {exc}", file=sys.stderr)
        return 2
    if args.format == "json":
        json.dump(report, sys.stdout, sort_keys=True, indent=2)
        print()
    else:
        if not report["cycles"] and not report["unsupported"]:
            print("No lock-order cycles or unsupported acquisitions found.")
        for cycle in report["cycles"]:
            print(f"possible deadlock: {' -> '.join(cycle['locks'])} -> {cycle['locks'][0]}")
            for edge in cycle["edges"]:
                print(f"  {edge['before']} -> {edge['after']} at {edge['source']['path']}:{edge['source']['line']}"
                      f" to {edge['target']['path']}:{edge['target']['line']} ({edge['via']})")
        for issue in report["unsupported"]:
            location = f"{issue.get('path')}:{issue.get('line', 0)}"
            print(f"unsupported {issue['kind']} at {location}: {issue['detail']}")
    return 1 if report["cycles"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
