"""Command-line interface for asyncio task lifecycle analysis."""

from __future__ import annotations

import argparse
import fnmatch
import json
import sys
from pathlib import Path

from .analyzer import Finding, analyze_file


def _files(paths: list[str], excludes: list[str]) -> list[Path]:
    result: set[Path] = set()
    for raw in paths:
        path = Path(raw)
        candidates = sorted(path.rglob("*.py")) if path.is_dir() else [path]
        for candidate in candidates:
            display = candidate.as_posix()
            if not any(fnmatch.fnmatch(display, pattern) or fnmatch.fnmatch(candidate.name, pattern)
                       for pattern in excludes):
                result.add(candidate)
    return sorted(result, key=lambda item: item.as_posix())


def _format(finding: Finding) -> str:
    return (f"{finding.path}:{finding.line}:{finding.column + 1}: {finding.rule} "
            f"[{finding.confidence}] {finding.message} ({' -> '.join(finding.evidence)})")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Find asyncio tasks without proven lifecycle ownership")
    parser.add_argument("paths", nargs="+", help="Python files or directories to inspect")
    parser.add_argument("--exclude", action="append", default=[], metavar="GLOB",
                        help="exclude paths matching a glob, repeatable")
    parser.add_argument("--format", choices=("text", "json"), default="text")
    parser.add_argument("--exit-zero", action="store_true", help="return 0 when findings exist")
    args = parser.parse_args(argv)
    try:
        files = _files(args.paths, args.exclude)
        findings = [finding for path in files for finding in analyze_file(path)]
    except (OSError, SyntaxError, UnicodeError) as error:
        print(f"async-task-auditor: {error}", file=sys.stderr)
        return 2
    if args.format == "json":
        print(json.dumps({"findings": [item.to_dict() for item in findings]}, sort_keys=True, indent=2))
    else:
        for finding in findings:
            print(_format(finding))
    return 1 if findings and not args.exit_zero else 0


if __name__ == "__main__":
    raise SystemExit(main())
