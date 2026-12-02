"""Command line interface for cancellation analysis."""

import argparse
import json
import sys

from .analyzer import scan_paths


def main() -> int:
    parser = argparse.ArgumentParser(description="Analyze Python async cancellation propagation")
    parser.add_argument("paths", nargs="+", help="Python files or directories to scan")
    args = parser.parse_args()
    try:
        result = scan_paths(args.paths)
    except OSError as exc:
        print(json.dumps({"error": str(exc)}, sort_keys=True), file=sys.stderr)
        return 2
    print(json.dumps(result, sort_keys=True, indent=2))
    return 2 if result["diagnostics"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
