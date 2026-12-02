"""Command line interface for the import boundary auditor."""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .analyzer import AnalysisError, analyze


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="python-import-boundary")
    parser.add_argument("root", help="source tree to analyze")
    parser.add_argument("--config", help="JSON file containing layers and allow/deny rules")
    parser.add_argument("--include-type-checking", action="store_true",
                        help="include imports guarded by TYPE_CHECKING")
    parser.add_argument("--max-files", type=int, default=20_000)
    parser.add_argument("--max-file-bytes", type=int, default=1_000_000)
    parser.add_argument("--unresolved", choices=("ignore", "warn", "error"), default="warn",
                        help="how unresolved imports affect the exit status")
    parser.add_argument("--output", default="-", help="JSON output path, or - for stdout")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    try:
        config = {}
        if args.config:
            config = json.loads(Path(args.config).read_text(encoding="utf-8"))
            if not isinstance(config, dict):
                raise AnalysisError("configuration must be a JSON object")
        if args.max_files < 1 or args.max_file_bytes < 1:
            raise AnalysisError("source limits must be positive")
        result = analyze(args.root, config=config, include_type_checking=args.include_type_checking,
                         max_files=args.max_files, max_file_bytes=args.max_file_bytes)
        rendered = json.dumps(result, sort_keys=True, indent=2, ensure_ascii=False) + "\n"
        if args.output == "-":
            sys.stdout.write(rendered)
        else:
            Path(args.output).write_text(rendered, encoding="utf-8")
        unresolved = result["summary"]["unresolved_count"]
        return 1 if result["violations"] or result["cycles"] or (
            args.unresolved == "error" and unresolved) else 0
    except (OSError, UnicodeError, json.JSONDecodeError, AnalysisError) as exc:
        print(f"python-import-boundary: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
