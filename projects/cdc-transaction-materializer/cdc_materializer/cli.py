"""Command-line interface for ingesting, inspecting, and replaying CDC JSONL."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Sequence

from .destination import SQLiteDestination
from .engine import ingest_path


def _positive_int(value: str) -> int:
    try:
        result = int(value)
    except ValueError as exc:
        raise argparse.ArgumentTypeError("must be an integer") from exc
    if result < 1:
        raise argparse.ArgumentTypeError("must be greater than zero")
    return result


def _add_ingest_args(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--database", "-d", required=True, help="SQLite destination file")
    parser.add_argument("--input", "-i", required=True, help="input JSON Lines file")
    parser.add_argument(
        "--max-transaction-events", type=_positive_int, default=10_000,
        help="maximum buffered row events in one source transaction (default: 10000)",
    )
    parser.add_argument(
        "--max-transaction-bytes", type=_positive_int, default=64 * 1024 * 1024,
        help="maximum serialized row bytes in one source transaction (default: 67108864)",
    )
    parser.add_argument(
        "--max-transaction-disk-bytes", type=_positive_int,
        help="maximum serialized payload bytes stored in a spill database (default: transaction byte limit)",
    )
    parser.add_argument(
        "--spill-path", help="SQLite spill file (default: DATABASE.cdc-buffer.sqlite3)",
    )


def _open_destination(path: str) -> SQLiteDestination:
    if path != ":memory:":
        Path(path).expanduser().resolve().parent.mkdir(parents=True, exist_ok=True)
    return SQLiteDestination(path)


def _run_replay(args: argparse.Namespace, *, replay: bool) -> int:
    with _open_destination(args.database) as destination:
        result = ingest_path(
            args.input,
            destination,
            max_transaction_events=args.max_transaction_events,
            max_transaction_bytes=args.max_transaction_bytes,
            max_transaction_disk_bytes=args.max_transaction_disk_bytes,
            spill_path=args.spill_path,
        )
        state = destination.inspect()
    output = {
        "mode": "replay" if replay else "ingest",
        "result": result.__dict__,
        "state": {
            "row_count": len(state["rows"]),
            "checkpoint_count": len(state["checkpoints"]),
            "pending_transactions": state["pending_transactions"],
            "applied_event_count": state["applied_event_count"],
        },
    }
    print(json.dumps(output, sort_keys=True, indent=2))
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="cdc-materializer",
        description="Crash-safe materialization of a strict Debezium-style JSON event subset.",
    )
    commands = parser.add_subparsers(dest="command", required=True)

    ingest = commands.add_parser("ingest", help="ingest a JSON Lines CDC stream")
    _add_ingest_args(ingest)

    inspect = commands.add_parser("inspect", help="show rows, checkpoints, and pending transactions")
    inspect.add_argument("--database", "-d", required=True, help="SQLite destination file")

    replay = commands.add_parser(
        "replay", help="safely replay a stream from its beginning; event identities deduplicate it"
    )
    _add_ingest_args(replay)
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        if args.command in ("ingest", "replay"):
            return _run_replay(args, replay=args.command == "replay")
        with _open_destination(args.database) as destination:
            print(json.dumps(destination.inspect(), sort_keys=True, indent=2))
        return 0
    except (OSError, ValueError, RuntimeError) as exc:
        print(f"cdc-materializer: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
