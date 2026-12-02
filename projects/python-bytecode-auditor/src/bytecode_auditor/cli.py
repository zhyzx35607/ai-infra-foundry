"""Command-line JSON interface."""

import argparse
import json
import sys
from pathlib import Path

from .analyzer import analyze
from .parser import AuditError, parse_document


def main() -> int:
    parser = argparse.ArgumentParser(description="Audit a bounded synthetic Python bytecode document")
    parser.add_argument("input", type=Path, help="JSON document path, or - for stdin")
    args = parser.parse_args()
    source = sys.stdin.buffer.read() if str(args.input) == "-" else args.input
    try:
        result = analyze(parse_document(source))
    except AuditError as exc:
        print(json.dumps({"error": str(exc)}, sort_keys=True), file=sys.stderr)
        return 2
    print(json.dumps(result, sort_keys=True, separators=(",", ":")))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
