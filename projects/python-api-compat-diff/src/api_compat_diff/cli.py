"""Command-line interface."""

import argparse
import json
import sys

from .analyzer import analyze_roots


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Compare public Python APIs without importing source packages"
    )
    parser.add_argument("before", help="older source root")
    parser.add_argument("after", help="newer source root")
    parser.add_argument("--pretty", action="store_true", help="indent JSON output")
    args = parser.parse_args()
    try:
        result = analyze_roots(args.before, args.after)
    except OSError as error:
        parser.error(str(error))
    json.dump(result, sys.stdout, sort_keys=True, indent=2 if args.pretty else None)
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
