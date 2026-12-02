"""Command-line entry point."""

from __future__ import annotations

import argparse
import json
import sys
from collections.abc import Sequence
from pathlib import Path

from .audit import audit
from .reader import Limits, VocabularyError, load_vocabulary


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Compare two tokenizer vocabulary revisions")
    parser.add_argument("old", type=Path, help="baseline vocabulary JSON")
    parser.add_argument("new", type=Path, help="candidate vocabulary JSON")
    parser.add_argument("--json", action="store_true", help="emit the complete JSON report")
    parser.add_argument("--max-tokens", type=int, default=1_000_000,
                        help="maximum vocabulary entries accepted per input")
    parser.add_argument("--max-merges", type=int, default=1_000_000,
                        help="maximum merge records accepted per input")
    parser.add_argument("--max-file-bytes", type=int, default=16 * 1024 * 1024,
                        help="maximum input size in bytes")
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    if min(args.max_tokens, args.max_merges, args.max_file_bytes) <= 0:
        print("limits must be positive", file=sys.stderr)
        return 2
    limits = Limits(max_tokens=args.max_tokens, max_merges=args.max_merges,
                    max_file_bytes=args.max_file_bytes)
    try:
        old = load_vocabulary(args.old, limits)
        new = load_vocabulary(args.new, limits)
    except VocabularyError as error:
        print(f"input error: {error}", file=sys.stderr)
        return 2
    report = audit(old, new, args.old.name, args.new.name)
    if args.json:
        print(json.dumps(report, ensure_ascii=False, sort_keys=True, separators=(",", ":")))
    else:
        print(f"Compatibility: {report['compatibility']}")
        print(f"{report['old_revision']} -> {report['new_revision']}")
        for finding in report["findings"]:
            affected = finding.get("token", finding.get("token_id", ""))
            suffix = f" [{affected}]" if affected != "" else ""
            print(f"{finding['severity']}: {finding['category']}{suffix}: {finding['message']}")
        if not report["findings"]:
            print("No differences found")
    return 1 if report["compatibility"] == "breaking" else 0


if __name__ == "__main__":
    raise SystemExit(main())
