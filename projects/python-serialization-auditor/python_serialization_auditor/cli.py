"""Command line interface."""
import argparse
import json
import sys

from .analyzer import analyze_path


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Find risky Python serialization boundaries")
    parser.add_argument("path", help="Python file or repository directory")
    parser.add_argument("--exclude", action="append", default=[], help="Glob to exclude (repeatable)")
    parser.add_argument("--allow", action="append", default=[], help="Glob matching file path or call name to allow")
    parser.add_argument("--pretty", action="store_true")
    args = parser.parse_args(argv)
    result = analyze_path(args.path, args.exclude, args.allow)
    print(json.dumps(result, indent=2 if args.pretty else None, sort_keys=True))
    return 1 if result["findings"] else 0


if __name__ == "__main__":
    sys.exit(main())
