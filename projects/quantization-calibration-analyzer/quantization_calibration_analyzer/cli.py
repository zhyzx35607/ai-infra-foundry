"""Command line interface."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .core import ValidationError, analyze, load_samples


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="quant-calibrate", description="Compare offline quantization calibration strategies")
    parser.add_argument("input", help="JSONL file with tensor records")
    parser.add_argument("--output", help="write report JSON to this file (default: stdout)")
    parser.add_argument("--strategies", default="minmax,percentile,histogram")
    parser.add_argument("--bits", type=int, default=8)
    parser.add_argument("--axis", type=int)
    parser.add_argument("--percentile", type=float, default=99.9)
    parser.add_argument("--histogram-bins", type=int, default=2048)
    parser.add_argument("--error-budget", type=float)
    parser.add_argument("--max-bytes", type=int, default=64_000_000)
    parser.add_argument("--max-values", type=int, default=10_000_000)
    args = parser.parse_args(argv)
    try:
        report = analyze(load_samples(args.input, max_bytes=args.max_bytes, max_values=args.max_values),
                         strategies=tuple(part.strip() for part in args.strategies.split(",") if part.strip()),
                         bits=args.bits, axis=args.axis, percentile=args.percentile,
                         histogram_bins=args.histogram_bins, error_budget=args.error_budget)
        rendered = json.dumps(report, sort_keys=True, indent=2, allow_nan=False) + "\n"
        if args.output:
            Path(args.output).write_text(rendered, encoding="utf-8")
        else:
            sys.stdout.write(rendered)
    except (OSError, ValidationError, ValueError) as exc:
        print(f"quant-calibrate: {exc}", file=sys.stderr)
        return 2
    return 1 if report["diagnostics"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
