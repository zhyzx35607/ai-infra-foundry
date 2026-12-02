"""Stable JSON command line interface."""

import argparse
import json
import sys

from .engine import analyze, compare


def _load(path: str):
    with open(path, encoding="utf-8") as stream:
        return json.load(stream)


def main() -> int:
    parser = argparse.ArgumentParser(description="Audit captured Linux process security metadata offline")
    parser.add_argument("snapshot", help="versioned JSON snapshot")
    parser.add_argument("--against", help="compare snapshot against this earlier snapshot")
    args = parser.parse_args()
    try:
        result = compare(_load(args.against), _load(args.snapshot)) if args.against else analyze(_load(args.snapshot))
    except (OSError, json.JSONDecodeError) as exc:
        print(json.dumps({"error": str(exc)}, sort_keys=True), file=sys.stderr)
        return 2
    print(json.dumps(result, sort_keys=True, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
