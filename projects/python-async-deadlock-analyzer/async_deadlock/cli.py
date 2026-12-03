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
    parser.add_argument("--max-paths", type=int, default=128)
    parser.add_argument("--max-cycles", type=int, default=128)
    parser.add_argument("--max-search-states", type=int, default=50_000)
    args = parser.parse_args()
    try:
        limits = AnalysisLimits(
            args.max_tasks,
            args.max_edges,
            args.max_cycle_length,
            args.max_paths,
            args.max_cycles,
            args.max_search_states,
        )
    except ValueError as exc:
        parser.error(str(exc))
    files: set[Path] = set()
    missing: list[Path] = []
    for root in args.paths:
        if root.is_file():
            files.add(root)
        elif root.is_dir():
            files.update(path for path in root.rglob("*.py") if path.is_file())
        else:
            missing.append(root)
    reports = [analyze_file(path, limits) for path in sorted(files, key=str)]
    reports.extend(
        {
            "file": str(path),
            "findings": [],
            "diagnostics": [
                {
                    "code": "input_error",
                    "message": "input path does not exist or is not readable",
                    "location": {"file": str(path), "line": 1, "column": 1},
                }
            ],
            "graph": {"nodes": [], "edges": []},
        }
        for path in sorted(missing, key=str)
    )
    reports.sort(key=lambda report: report["file"])
    print(json.dumps({"results": reports}, sort_keys=True, separators=(",", ":")))


if __name__ == "__main__":
    main()
