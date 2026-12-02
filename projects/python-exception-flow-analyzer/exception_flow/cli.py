from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .analyzer import AnalysisConfig, Analyzer


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Statically analyze Python exception propagation")
    parser.add_argument("paths", nargs="+", help="Python files to analyze")
    parser.add_argument("--max-files", type=int, default=200)
    parser.add_argument("--max-nodes", type=int, default=100_000)
    parser.add_argument("--max-call-depth", type=int, default=12)
    args = parser.parse_args(argv)
    try:
        result = Analyzer(AnalysisConfig(args.max_files, args.max_nodes, args.max_call_depth)).analyze(
            [Path(p) for p in args.paths])
    except (OSError, SyntaxError, ValueError) as exc:
        print(json.dumps({"error": str(exc)}, sort_keys=True), file=sys.stderr)
        return 2
    json.dump(result, sys.stdout, sort_keys=True, separators=(",", ":"))
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
