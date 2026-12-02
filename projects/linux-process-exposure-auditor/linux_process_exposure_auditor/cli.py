"""Command-line interface for offline snapshot analysis."""

import argparse
import json
import sys
from pathlib import Path

from .engine import analyze, compare

MAX_INPUT_BYTES = 4 * 1024 * 1024


def read_snapshot(path: str) -> dict:
    if path == "-":
        raw = sys.stdin.buffer.read(MAX_INPUT_BYTES + 1)
    else:
        raw = Path(path).read_bytes()
    if len(raw) > MAX_INPUT_BYTES:
        raise ValueError(f"input exceeds {MAX_INPUT_BYTES} byte limit")
    return json.loads(raw)


def main() -> None:
    parser = argparse.ArgumentParser(description="Offline Linux process exposure auditor")
    commands = parser.add_subparsers(dest="command", required=True)
    analyze_parser = commands.add_parser("analyze")
    analyze_parser.add_argument("--snapshot", required=True)
    diff_parser = commands.add_parser("diff")
    diff_parser.add_argument("--before", required=True)
    diff_parser.add_argument("--after", required=True)
    args = parser.parse_args()
    try:
        result = analyze(read_snapshot(args.snapshot)) if args.command == "analyze" else compare(
            read_snapshot(args.before), read_snapshot(args.after)
        )
        print(json.dumps(result, indent=2, sort_keys=True))
    except (OSError, json.JSONDecodeError, ValueError) as error:
        parser.exit(2, f"error: {error}\n")


if __name__ == "__main__":
    main()
