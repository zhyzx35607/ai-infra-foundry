"""Command line interface for the wheel auditor."""

from __future__ import annotations

import argparse
import json
import sys

from .archive import ArchiveLimits
from .audit import audit_wheel, load_target


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Statically inspect wheel platform and native ABI requirements"
    )
    parser.add_argument("wheel")
    parser.add_argument("--target", required=True, help="JSON deployment target matrix")
    parser.add_argument("--max-archive-bytes", type=int, default=100 * 1024 * 1024)
    parser.add_argument("--max-members", type=int, default=10000)
    parser.add_argument("--max-member-bytes", type=int, default=32 * 1024 * 1024)
    args = parser.parse_args()
    try:
        limits = ArchiveLimits(args.max_archive_bytes, args.max_members, args.max_member_bytes)
        report = audit_wheel(args.wheel, load_target(args.target), limits)
        print(json.dumps(report, sort_keys=True, separators=(",", ":")))
        return 0 if report["compatible"] else 1
    except (OSError, ValueError, TypeError, KeyError, json.JSONDecodeError) as exc:
        print(json.dumps({"schema_version": 1, "error": str(exc)}, sort_keys=True), file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
