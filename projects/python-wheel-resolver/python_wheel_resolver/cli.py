"""JSON fixture CLI."""
import argparse
import json
import sys

from .resolver import ResolutionError, resolve


def main() -> int:
    parser = argparse.ArgumentParser(description="Plan compatible Python wheel selections")
    parser.add_argument("metadata", help="local JSON metadata fixture")
    args = parser.parse_args()
    try:
        with open(args.metadata, encoding="utf-8") as source:
            result = resolve(json.load(source))
    except (OSError, json.JSONDecodeError, ResolutionError, KeyError) as exc:
        print(json.dumps({"error": str(exc)}, sort_keys=True), file=sys.stderr)
        return 2
    print(json.dumps(result, sort_keys=True, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
