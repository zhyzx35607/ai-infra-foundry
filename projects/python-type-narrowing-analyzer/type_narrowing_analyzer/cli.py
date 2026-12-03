"""JSONL command line interface."""
from __future__ import annotations
import argparse
import json
from .analyzer import scan_paths


def main() -> int:
    parser = argparse.ArgumentParser(description="Analyze Python type narrowing and reachable branches")
    parser.add_argument("paths", nargs="+", help="Python files or directories")
    args = parser.parse_args()
    result = scan_paths(args.paths)
    for finding in result["findings"]:
        print(json.dumps({"kind": "finding", **finding}, sort_keys=True))
    for diagnostic in result["diagnostics"]:
        print(json.dumps({"kind": "diagnostic", **diagnostic}, sort_keys=True))
    return 1 if result["findings"] else 0

if __name__ == "__main__":
    raise SystemExit(main())
