"""Command line entry point."""
import argparse
import json
import sys

from .analyzer import analyze, parse_jsonl


def main() -> int:
    parser = argparse.ArgumentParser(description="Analyze Linux perf event multiplexing samples")
    parser.add_argument("input", nargs="?", default="-", help="JSONL input file (default: stdin)")
    args = parser.parse_args()
    try:
        if args.input == "-":
            lines = sys.stdin
            report = analyze(*parse_jsonl(lines))
        else:
            with open(args.input, encoding="utf-8") as source:
                report = analyze(*parse_jsonl(source))
    except OSError as exc:
        parser.error(str(exc))
    json.dump(report, sys.stdout, indent=2, sort_keys=True)
    sys.stdout.write("\n")
    return 1 if report["diagnostics"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
