"""Command-line interface for mutable alias analysis."""

from __future__ import annotations

import argparse
import json
import sys

from .analyzer import analyze_paths


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="mutable-alias-analyzer")
    parser.add_argument("paths", nargs="+", help="Python files or directories")
    parser.add_argument("--exclude", action="append", default=[], help="exclude paths containing text")
    parser.add_argument("--max-files", type=int, default=500)
    parser.add_argument("--max-bytes", type=int, default=2_000_000)
    parser.add_argument("--max-call-depth", type=int, default=3)
    parser.add_argument("--format", choices=("json", "text"), default="text")
    args = parser.parse_args(argv)
    try:
        report = analyze_paths(args.paths, exclusions=tuple(args.exclude), max_files=args.max_files,
                               max_bytes=args.max_bytes, max_call_depth=args.max_call_depth)
    except (OSError, UnicodeError, SyntaxError, ValueError) as exc:
        print(f"mutable-alias-analyzer: {exc}", file=sys.stderr)
        return 2
    if args.format == "json":
        json.dump(report, sys.stdout, sort_keys=True, indent=2)
        print()
    else:
        for finding in report["findings"]:
            site = finding["mutation_site"]
            print(f"{finding['kind']} [{finding['confidence']}] at {site['path']}:{site['line']}:{site['column']} "
                  f"{finding['target']} via {' -> '.join(finding['alias_path'])}")
        if not report["findings"]:
            print("No mutable alias escapes or mutations found.")
    return 1 if report["findings"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
