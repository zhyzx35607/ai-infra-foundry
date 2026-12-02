"""Command-line interface."""
import argparse
import json
import sys

from .resolver import analyze


def main() -> int:
    parser = argparse.ArgumentParser(description="Audit Python imports without executing code")
    parser.add_argument("--source-root", action="append", required=True)
    parser.add_argument("--search-root", action="append", default=[])
    parser.add_argument("--max-files", type=int, default=10000)
    parser.add_argument("--max-depth", type=int, default=32)
    args = parser.parse_args()
    try:
        result = analyze(args.source_root, args.search_root, args.max_files, args.max_depth)
    except (OSError, ValueError) as exc:
        print(json.dumps({"error": str(exc)}, sort_keys=True), file=sys.stderr)
        return 2
    print(json.dumps(result, sort_keys=True, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
