"""Command line interface for import graph scans and incremental plans."""

import argparse
import json
from pathlib import Path

from .engine import ImportGraph, ResolverConfig


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", nargs="+", type=Path, help="ordered Python package roots")
    parser.add_argument(
        "--changed", action="append", type=Path, default=[], help="changed or deleted file"
    )
    parser.add_argument("--ambiguous", choices=("diagnose", "first"), default="diagnose")
    parser.add_argument("--no-namespace-packages", action="store_true")
    args = parser.parse_args()
    graph = ImportGraph(
        ResolverConfig(tuple(args.roots), not args.no_namespace_packages, args.ambiguous)
    )
    graph.build()
    invalidated = graph.update(args.changed) if args.changed else set()
    output = graph.summary()
    output["invalidation"] = sorted(invalidated)
    print(json.dumps(output, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
