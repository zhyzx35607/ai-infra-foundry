"""JSON command-line interface."""

from __future__ import annotations

import argparse
import json
from pathlib import Path

from .analyzer import AnalysisLimits, analyze_file


def main() -> None:
    parser = argparse.ArgumentParser(description="Analyze asyncio wait-for cycles in Python source")
    parser.add_argument("paths", nargs="+", type=Path)
    parser.add_argument("--max-tasks", type=int, default=128)
    parser.add_argument("--max-edges", type=int, default=512)
    parser.add_argument("--max-cycle-length", type=int, default=16)
    args = parser.parse_args()
    limits = AnalysisLimits(args.max_tasks, args.max_edges, args.max_cycle_length)
    files = sorted({p for root in args.paths for p in ([root] if root.is_file() else root.rglob("*.py")) if p.is_file()})
    reports = [analyze_file(path, limits) for path in files]
    print(json.dumps({"results": reports}, sort_keys=True, separators=(",", ":")))


if __name__ == "__main__":
    main()
