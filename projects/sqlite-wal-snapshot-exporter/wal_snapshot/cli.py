"""Command-line interface for committed SQLite WAL snapshot extraction."""

from __future__ import annotations

import argparse
import json
import sys
from dataclasses import asdict
from pathlib import Path
from typing import Sequence

from .export import SnapshotExportError, export_snapshot
from .parser import MAX_DATABASE_PAGES, SnapshotError


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="wal-snapshot-export",
        description=(
            "Export a standalone SQLite database by overlaying the last committed "
            "WAL transaction on a quiescent database file."
        ),
    )
    parser.add_argument("database", type=Path, help="source SQLite database file")
    parser.add_argument("output", type=Path, help="standalone snapshot destination")
    parser.add_argument("--wal", type=Path, help="WAL file (default: DATABASE-wal)")
    parser.add_argument(
        "--max-pages",
        type=int,
        default=MAX_DATABASE_PAGES,
        help=f"maximum database pages accepted (default: {MAX_DATABASE_PAGES})",
    )
    parser.add_argument("--json", action="store_true", help="print result as JSON")
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    try:
        result = export_snapshot(
            args.database,
            args.wal,
            args.output,
            max_pages=args.max_pages,
        )
    except (SnapshotExportError, SnapshotError, OSError, ValueError) as exc:
        print(f"wal-snapshot-export: error: {exc}", file=sys.stderr)
        return 2

    if args.json:
        print(json.dumps(asdict(result), sort_keys=True))
    else:
        print(
            f"exported {result.database_pages} pages ({result.page_size} bytes/page) "
            f"to {result.output_path}; committed WAL frames: {result.committed_frames}; "
            f"incomplete tail ignored: {'yes' if result.incomplete_tail else 'no'}"
        )
        for diagnostic in result.diagnostics:
            print(f"diagnostic: {diagnostic}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
