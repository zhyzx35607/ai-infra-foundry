"""Command-line interface for the offline dependency planner."""

from __future__ import annotations

import argparse
import json
import sys
from collections.abc import Sequence
from pathlib import Path

from . import ResolutionConflict, explain_conflict, load_metadata, resolve


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="python-dependency-lock-planner")
    subparsers = parser.add_subparsers(dest="command", required=True)
    for command in ("resolve", "explain"):
        subparser = subparsers.add_parser(command)
        subparser.add_argument("request", type=Path, help="JSON request file")
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    try:
        request = json.loads(args.request.read_text(encoding="utf-8"))
        metadata = load_metadata(request)
        common = {
            "python_version": request["python_version"],
            "search_limit": request.get("search_limit", 10000),
        }
        if args.command == "explain":
            result = explain_conflict(metadata, request["requirements"], **common)
        else:
            result = resolve(metadata, request["requirements"], **common)
    except (
        OSError,
        json.JSONDecodeError,
        KeyError,
        TypeError,
        ValueError,
        ResolutionConflict,
    ) as error:
        print(json.dumps({"error": str(error)}, sort_keys=True), file=sys.stderr)
        return 2
    json.dump(result, sys.stdout, sort_keys=True, indent=2)
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
