"""Command-line interface."""

from __future__ import annotations

import argparse
import json
import sys

from .analyzer import analyze
from .parser import SnapshotError, load_snapshot


def main() -> int:
    parser = argparse.ArgumentParser(description="Analyze bounded Python heap snapshot JSON")
    parser.add_argument("snapshot", help="snapshot JSON file")
    parser.add_argument("--previous", help="optional earlier snapshot for a diff")
    parser.add_argument("--max-bytes", type=int, default=64 * 1024 * 1024)
    parser.add_argument("--max-records", type=int, default=1_000_000)
    parser.add_argument("--max-nodes", type=int, default=1_000_000)
    parser.add_argument("--max-edges", type=int, default=5_000_000)
    parser.add_argument("--select", action="append", default=[], metavar="OBJECT_ID", help="include shortest root path to this object")
    args = parser.parse_args()
    try:
        snapshot = load_snapshot(args.snapshot, max_bytes=args.max_bytes, max_records=args.max_records)
        previous = load_snapshot(args.previous, max_bytes=args.max_bytes, max_records=args.max_records) if args.previous else None
        report = analyze(snapshot, previous=previous, max_nodes=args.max_nodes, max_edges=args.max_edges, selected=tuple(args.select))
    except (SnapshotError, OSError) as exc:
        print(json.dumps({"error": str(exc)}, sort_keys=True), file=sys.stderr)
        return 2
    json.dump(report, sys.stdout, sort_keys=True, separators=(",", ":"))
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
