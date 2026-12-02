"""Bounded command line interface."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .profiler import ProfileError, capture, diff, load_profile


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="import-cost")
    commands = parser.add_subparsers(dest="command", required=True)
    profile = commands.add_parser("profile", help="capture importtime for Python code")
    profile.add_argument("--code", required=True)
    profile.add_argument("--python", default=sys.executable)
    profile.add_argument("--timeout", type=float, default=10.0)
    profile.add_argument("--cwd")
    profile.add_argument("--output", required=True)
    compare = commands.add_parser("diff", help="compare two profile JSON files")
    compare.add_argument("before")
    compare.add_argument("after")
    compare.add_argument("--min-added-us", type=int, default=0)
    compare.add_argument("--regression-us", type=int, default=1000)
    compare.add_argument("--regression-percent", type=float, default=10.0)
    compare.add_argument("--output")
    args = parser.parse_args(argv)
    try:
        if args.command == "profile":
            data = capture(args.code, python=args.python, timeout=args.timeout, cwd=args.cwd)
            target = Path(args.output)
        else:
            data = diff(load_profile(args.before), load_profile(args.after), min_added_us=args.min_added_us,
                        regression_us=args.regression_us, regression_percent=args.regression_percent)
            target = Path(args.output) if args.output else None
        encoded = json.dumps(data, indent=2, sort_keys=True) + "\n"
        if target:
            target.write_text(encoded, encoding="utf-8")
        else:
            sys.stdout.write(encoded)
    except (ProfileError, OSError, ValueError) as exc:
        parser.error(str(exc))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
