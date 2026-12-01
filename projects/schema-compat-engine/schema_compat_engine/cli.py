"""Command-line interface for schema compatibility analysis."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .engine import SchemaError, compare


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Compare two bounded JSON Schema documents")
    parser.add_argument("old", type=Path, help="old schema JSON file")
    parser.add_argument("new", type=Path, help="new schema JSON file")
    parser.add_argument("--fail-on", choices=("breaking", "backward", "forward", "any"), default="breaking")
    args = parser.parse_args(argv)
    try:
        old = json.loads(args.old.read_text(encoding="utf-8"))
        new = json.loads(args.new.read_text(encoding="utf-8"))
        result = compare(old, new)
    except (OSError, json.JSONDecodeError, SchemaError) as exc:
        print(json.dumps({"error": str(exc)}, sort_keys=True), file=sys.stderr)
        return 2
    print(json.dumps(result.to_dict(), sort_keys=True, separators=(",", ":")))
    failed = {
        "breaking": not result.backward_compatible and not result.forward_compatible,
        "backward": not result.backward_compatible,
        "forward": not result.forward_compatible,
        "any": bool(result.diagnostics),
    }[args.fail_on]
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
