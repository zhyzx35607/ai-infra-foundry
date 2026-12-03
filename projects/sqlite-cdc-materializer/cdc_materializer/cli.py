"""Command line interface for the SQLite CDC materializer."""

from __future__ import annotations

import argparse
from collections import Counter
from dataclasses import asdict, is_dataclass
import json
import sys
from pathlib import Path
from typing import Any, TextIO

from .engine import Engine


def _jsonable(value: Any) -> Any:
    """Convert common engine result types into stable JSON values."""
    if is_dataclass(value):
        return asdict(value)
    if isinstance(value, dict):
        return {str(key): _jsonable(item) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [_jsonable(item) for item in value]
    if value is None or isinstance(value, (str, int, float, bool)):
        return value
    return str(value)


def _event_name(result: Any) -> str:
    if result is None:
        return "accepted"
    if isinstance(result, str):
        return result
    if isinstance(result, dict):
        status = result.get("status")
        return str(status) if status is not None else "accepted"
    status = getattr(result, "status", None)
    return str(status) if status is not None else "accepted"


def _open_input(path: str) -> tuple[TextIO, bool]:
    if path == "-":
        return sys.stdin, False
    return Path(path).open("r", encoding="utf-8"), True


def _apply(engine: Engine, source: str) -> int:
    stream, should_close = _open_input(source)
    records = 0
    events: Counter[str] = Counter()
    try:
        for line_number, line in enumerate(stream, 1):
            if not line.strip():
                continue
            try:
                result = engine.apply_jsonl_line(line)
            except Exception as exc:
                print(f"{source}:{line_number}: {exc}", file=sys.stderr)
                return 2
            records += 1
            events[_event_name(result)] += 1
    except OSError as exc:
        print(f"{source}: {exc}", file=sys.stderr)
        return 2
    finally:
        if should_close:
            stream.close()

    print(json.dumps({"records": records, "events": dict(sorted(events.items()))}, sort_keys=True))
    return 0


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="cdc-materializer",
        description="Apply versioned CDC transaction JSONL to a SQLite database.",
    )
    commands = parser.add_subparsers(dest="command", required=True)

    apply_parser = commands.add_parser("apply", help="apply records from a JSONL file or stdin")
    apply_parser.add_argument("--db", required=True, help="SQLite database path")
    apply_parser.add_argument(
        "--max-staged-bytes",
        type=int,
        default=8 * 1024 * 1024,
        help="maximum durable staged input bytes (default: 8388608)",
    )
    apply_parser.add_argument("input", nargs="?", default="-", help="JSONL path, or - for stdin")

    inspect_parser = commands.add_parser("inspect", help="show committed offsets and staged input")
    inspect_parser.add_argument("--db", required=True, help="SQLite database path")

    resume_parser = commands.add_parser("resume", help="show staged transactions or continue from JSONL")
    resume_parser.add_argument("--db", required=True, help="SQLite database path")
    resume_parser.add_argument("input", nargs="?", help="optional JSONL continuation file, or - for stdin")
    resume_parser.add_argument(
        "--max-staged-bytes",
        type=int,
        default=8 * 1024 * 1024,
        help="maximum durable staged input bytes (default: 8388608)",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    if getattr(args, "max_staged_bytes", 1) < 1:
        print("--max-staged-bytes must be positive", file=sys.stderr)
        return 2

    try:
        engine = Engine(args.db, max_staged_bytes=getattr(args, "max_staged_bytes", 8 * 1024 * 1024))
        if args.command == "apply":
            return _apply(engine, args.input)
        if args.command == "inspect":
            print(json.dumps(_jsonable(engine.inspect()), indent=2, sort_keys=True))
            return 0
        if args.command == "resume":
            staged = engine.resume()
            if args.input is None:
                print(json.dumps(_jsonable(staged), indent=2, sort_keys=True))
                return 0
            return _apply(engine, args.input)
    except Exception as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
