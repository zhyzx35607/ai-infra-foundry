"""CLI for static async lock analysis."""

from __future__ import annotations

import argparse
import json
import sys

from .analyzer import analyze_paths


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="async-lock-order-analyzer")
    parser.add_argument("paths", nargs="+", help="Python files or directories")
    parser.add_argument("--exclude", action="append", default=[], help="exclude paths containing this text")
    parser.add_argument("--max-files", type=int, default=500)
    parser.add_argument("--max-bytes", type=int, default=2_000_000)
    parser.add_argument("--max-depth", type=int, default=8,
                        help="maximum async helper-summary depth")
    parser.add_argument("--alias", action="append", default=[], metavar="NAME=CANONICAL",
                        help="treat a lock expression as another lock identity (repeatable)")
    parser.add_argument("--format", choices=("json", "text"), default="text")
    args = parser.parse_args(argv)
    try:
        aliases = {}
        for item in args.alias:
            if "=" not in item:
                raise ValueError(f"invalid alias {item!r}; expected NAME=CANONICAL")
            name, canonical = item.split("=", 1)
            if not name or not canonical:
                raise ValueError(f"invalid alias {item!r}; both names must be nonempty")
            aliases[name] = canonical
        report = analyze_paths(args.paths, max_files=args.max_files, max_bytes=args.max_bytes,
                               max_depth=args.max_depth, aliases=aliases,
                               exclusions=tuple(args.exclude))
    except (OSError, ValueError) as exc:
        print(f"async-lock-order-analyzer: {exc}", file=sys.stderr)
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
