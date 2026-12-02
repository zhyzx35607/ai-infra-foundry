"""Command line interface."""

from __future__ import annotations

import argparse
import json

from .analyzer import analyze


def main() -> int:
    parser = argparse.ArgumentParser(description="Compare Python public API annotations.")
    parser.add_argument("before")
    parser.add_argument("after")
    parser.add_argument("--format", choices=("text", "json"), default="text")
    parser.add_argument("--include-private", action="store_true")
    args = parser.parse_args()
    findings = analyze(args.before, args.after, include_private=args.include_private)
    if args.format == "json":
        print(json.dumps([f.to_dict() for f in findings], sort_keys=True, indent=2))
    elif not findings:
        print("No public API compatibility changes found.")
    else:
        for finding in findings:
            location = f"{finding.source.path}:{finding.source.line}:{finding.source.column}" if finding.source else ""
            print(f"[{finding.impact}] {finding.category}: {finding.symbol}: {finding.message}" + (f" ({location})" if location else ""))
    return 1 if any(f.impact == "breaking" for f in findings) else 0


if __name__ == "__main__":
    raise SystemExit(main())
