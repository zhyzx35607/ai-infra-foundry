"""Command-line interface."""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

from .analyzer import AnalysisError, Limits, analyze, dumps


def main() -> int:
    parser = argparse.ArgumentParser(description="Read-only heuristic analysis of rebase change interactions")
    parser.add_argument("branch", help="branch or commit to rebase")
    parser.add_argument("upstream", help="upstream branch or commit")
    parser.add_argument("--repo", default=".", help="Git worktree (default: current directory)")
    parser.add_argument("--max-commits", type=int, default=500)
    parser.add_argument("--max-files", type=int, default=5000)
    parser.add_argument("--max-diff-bytes", type=int, default=8_000_000)
    parser.add_argument("--adjacency", type=int, default=2)
    args = parser.parse_args()
    if min(args.max_commits, args.max_files, args.max_diff_bytes) < 1 or args.adjacency < 0:
        parser.error("limits must be positive and adjacency must be non-negative")
    try:
        report = analyze(Path(args.repo), args.branch, args.upstream,
                         Limits(args.max_commits, args.max_files, args.max_diff_bytes, args.adjacency))
    except AnalysisError as exc:
        print(f"git-rebase-impact: {exc}", file=sys.stderr)
        return 2
    sys.stdout.write(dumps(report))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
