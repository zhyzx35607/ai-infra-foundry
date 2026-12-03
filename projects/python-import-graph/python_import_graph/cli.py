"""Command line interface for import graph scans and incremental plans."""

import argparse
import json
from pathlib import Path

from .engine import ImportGraph, ResolverConfig


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", nargs="+", type=Path, help="Python source roots")
    parser.add_argument(
        "--changed", action="append", type=Path, default=[], help="changed or deleted file"
    )
    parser.add_argument("--ambiguous", choices=("diagnose", "first"), default="diagnose")
    parser.add_argument("--no-namespace-packages", action="store_true")
    parser.add_argument("--exclude", action="append", default=[], help="exclude relative path glob")
    parser.add_argument("--max-files", type=int, default=10_000)
    parser.add_argument("--max-file-bytes", type=int, default=1_000_000)
    parser.add_argument("--impact", type=Path, help="report reverse dependency impact for this file")
    args = parser.parse_args()
    try:
        graph = ImportGraph(
            ResolverConfig(
                tuple(args.roots),
                not args.no_namespace_packages,
                args.ambiguous,
                args.max_file_bytes,
                args.max_files,
                tuple(args.exclude),
            )
        )
    except ValueError as error:
        parser.error(str(error))
    graph.build()
    invalidated = graph.update(args.changed) if args.changed else set()
    output = graph.summary()
    output["invalidation"] = sorted(invalidated)
    if args.impact:
        output["impact"] = sorted(graph.reverse_closure({str(args.impact.resolve())}))
    print(json.dumps(output, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
