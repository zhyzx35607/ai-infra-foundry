"""Command line report generation for labeled embedding-pair JSONL."""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from . import __version__
from .core import examples, read_pairs, report


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="embedding-calibrate")
    parser.add_argument("input", help="JSONL rows containing left, right, label, and optional slice")
    parser.add_argument("--metric", choices=("cosine", "dot", "euclidean"), default="cosine")
    parser.add_argument("--validation-fraction", type=float, default=0.2)
    parser.add_argument("--max-rows", type=int, default=1_000_000)
    parser.add_argument("--max-line-bytes", type=int, default=1_000_000)
    parser.add_argument("--ece-bins", type=int, default=10)
    parser.add_argument("--output", default="-")
    args = parser.parse_args(argv)
    try:
        if args.ece_bins < 1:
            raise ValueError("ece-bins must be positive")
        with Path(args.input).open(encoding="utf-8") as stream:
            pairs = read_pairs(stream, max_rows=args.max_rows,
                               max_line_bytes=args.max_line_bytes)
        result = report(examples(pairs, args.metric), metric=args.metric,
                        validation_fraction=args.validation_fraction, ece_bins=args.ece_bins)
        result["tool_version"] = __version__
        rendered = json.dumps(result, sort_keys=True, indent=2, allow_nan=False) + "\n"
        if args.output == "-":
            sys.stdout.write(rendered)
        else:
            Path(args.output).write_text(rendered, encoding="utf-8")
        return 0
    except (OSError, ValueError) as exc:
        print(f"embedding-calibrate: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
