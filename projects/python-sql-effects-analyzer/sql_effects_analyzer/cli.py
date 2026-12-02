"""Command line interface for the SQL effects analyzer."""

from __future__ import annotations

import argparse
import json
import sys

from .analyzer import scan_paths


def main() -> int:
    parser = argparse.ArgumentParser(description="Find Python database transaction-boundary hazards")
    parser.add_argument("paths", nargs="+", help="Python files or directories to analyze")
    parser.add_argument("--format", choices=("text", "json"), default="text")
    args = parser.parse_args()
    result = scan_paths(args.paths)
    if args.format == "json":
        print(json.dumps(result, sort_keys=True, indent=2))
    else:
        for finding in result["findings"]:
            print(f"{finding['file']}:{finding['line']}:{finding['column']}: "
                  f"{finding['kind']} [{finding['confidence']}] {finding['message']}")
        for diagnostic in result["diagnostics"]:
            print(f"{diagnostic['file']}:{diagnostic['line']}: unresolved: {diagnostic['message']}")
        if not result["findings"] and not result["diagnostics"]:
            print("No database transaction hazards found.")
    return 1 if result["findings"] else 0


if __name__ == "__main__":
    sys.exit(main())
