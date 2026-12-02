"""Command-line interface for resource ownership analysis."""

from __future__ import annotations

import argparse
import json
import sys

from .analyzer import analyze_paths


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="resource-ownership")
    parser.add_argument("paths", nargs="+", help="Python files or directories")
    parser.add_argument("--format", choices=("text", "json"), default="text")
    parser.add_argument("--max-files", type=int, default=500)
    parser.add_argument("--max-bytes", type=int, default=2_000_000)
    parser.add_argument("--max-paths", type=int, default=128)
    parser.add_argument("--max-loop-iterations", type=int, default=2)
    parser.add_argument("--exclude", action="append", default=[])
    parser.add_argument("--summary", action="append", default=[], metavar="CALL=EFFECT",
                        help="effect: acquire, release:N, transfer:N, or returns")
    args = parser.parse_args(argv)
    summaries = {}
    try:
        for entry in args.summary:
            call, effect = entry.split("=", 1)
            if effect == "acquire":
                summaries[call] = {"acquire": True}
            elif effect == "returns":
                summaries[call] = {"returns_resource": True}
            elif effect.startswith("release:"):
                summaries[call] = {"release_arg": int(effect.split(":", 1)[1])}
            elif effect.startswith("transfer:"):
                summaries[call] = {"transfer_arg": int(effect.split(":", 1)[1])}
            else:
                raise ValueError(f"unknown summary effect {effect!r}")
        report = analyze_paths(args.paths, max_files=args.max_files, max_bytes=args.max_bytes,
                               max_paths=args.max_paths,
                               max_loop_iterations=args.max_loop_iterations,
                               exclusions=tuple(args.exclude), summaries=summaries)
    except (OSError, ValueError) as exc:
        print(f"resource-ownership: {exc}", file=sys.stderr)
        return 2
    if args.format == "json":
        json.dump(report, sys.stdout, sort_keys=True, indent=2)
        print()
    else:
        if not report["diagnostics"]:
            print("No ownership diagnostics.")
        for item in report["diagnostics"]:
            loc = item["location"]
            print(f"{item['kind']} at {loc['path']}:{loc['line']}:{loc['column']}: {item['message']}")
            for step in item["trace"]:
                print(f"  {step}")
        for item in report["truncations"]:
            print(f"analysis truncated ({item['kind']}) at {item['path']}:{item.get('line', 0)} "
                  f"limit={item.get('limit', 'n/a')}")
    return 1 if report["diagnostics"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
