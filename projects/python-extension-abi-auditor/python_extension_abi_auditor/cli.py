"""JSON command-line interface."""

from __future__ import annotations

import argparse
import json
import sys

from .auditor import ArchiveLimits, WheelInputError, audit_wheel


def main() -> int:
    parser = argparse.ArgumentParser(description="Audit wheel Python and native ABI compatibility")
    parser.add_argument("wheel")
    parser.add_argument("--target", required=True, help="JSON target object or array of targets")
    parser.add_argument("--max-archive-bytes", type=int, default=100 * 1024 * 1024)
    parser.add_argument("--max-members", type=int, default=10_000)
    parser.add_argument("--max-member-bytes", type=int, default=32 * 1024 * 1024)
    args = parser.parse_args()
    try:
        with open(args.target, encoding="utf-8") as stream:
            target = json.load(stream)
        if not isinstance(target, (dict, list)):
            raise WheelInputError("target matrix must be a JSON object or array")
        report = audit_wheel(args.wheel, target, ArchiveLimits(
            max_archive_bytes=args.max_archive_bytes,
            max_members=args.max_members,
            max_member_bytes=args.max_member_bytes,
        ))
        print(json.dumps(report, sort_keys=True, separators=(",", ":")))
        return 0 if report["compatible"] else 1
    except (OSError, ValueError, TypeError, json.JSONDecodeError) as exc:
        print(json.dumps({"schema_version": 1, "error": str(exc)}, sort_keys=True), file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
