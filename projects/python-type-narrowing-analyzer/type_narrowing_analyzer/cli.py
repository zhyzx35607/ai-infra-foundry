"""Command-line interface for the narrowing analyzer."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .analyzer import analyze


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="type-narrow", description="Analyze Python union narrowing"
    )
    parser.add_argument("source", help="Python source path, or - for stdin")
    parser.add_argument("--format", choices=("text", "json"), default="text")
    args = parser.parse_args(argv)
    try:
        if args.source == "-":
            source = sys.stdin.read()
            filename = "<stdin>"
        else:
            path = Path(args.source)
            source = path.read_text(encoding="utf-8")
            filename = str(path)
    except OSError as exc:
        print(f"type-narrow: {exc}", file=sys.stderr)
        return 2
    diagnostics = analyze(source, filename)
    if args.format == "json":
        print(
            json.dumps(
                [diagnostic.to_dict() for diagnostic in diagnostics], sort_keys=True, indent=2
            )
        )
    else:
        for diagnostic in diagnostics:
            print(
                f"{filename}:{diagnostic.line}:{diagnostic.column}: {diagnostic.code}: {diagnostic.message}"
            )
            print(f"  inferred type: {diagnostic.inferred_type}")
            print(f"  {diagnostic.explanation}")
    return 1 if diagnostics else 0


if __name__ == "__main__":
    raise SystemExit(main())
