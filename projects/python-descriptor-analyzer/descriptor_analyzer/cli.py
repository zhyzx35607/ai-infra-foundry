"""Command line interface for descriptor analysis."""

import argparse
import json

from .analyzer import scan_paths


def main() -> int:
    parser = argparse.ArgumentParser(description="Analyze Python attribute and descriptor lookup")
    parser.add_argument("paths", nargs="+", help="Python files or directories to scan")
    parser.add_argument("--max-depth", type=int, default=12, help="maximum inheritance traversal depth")
    parser.add_argument("--max-files", type=int, default=1000, help="maximum Python files to scan")
    parser.add_argument("--format", choices=("json", "text"), default="json")
    args = parser.parse_args()
    result = scan_paths(args.paths, max(1, args.max_depth), max(1, args.max_files))
    if args.format == "json":
        print(json.dumps(result, sort_keys=True, indent=2))
    else:
        for finding in result["findings"]:
            location = finding["location"]
            print(f"{finding['file']}:{location['line']}:{location['column']}: "
                  f"{finding['confidence']} {finding['kind']}: {finding['message']}")
        for diagnostic in result["diagnostics"]:
            print(f"{diagnostic.get('file', '<input>')}:{diagnostic['line']}: {diagnostic['message']}")
    return 2 if result["diagnostics"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
