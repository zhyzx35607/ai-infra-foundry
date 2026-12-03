"""Streaming orchestration for normalized CDC records."""

from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Callable, Iterable, TextIO

from .buffer import TransactionBuffer
from .destination import SQLiteDestination
from .events import CDCEvent, normalize_record


class IngestError(ValueError):
    """Raised when an input stream violates the supported ordering contract."""


@dataclass(frozen=True)
class IngestResult:
    records: int
    committed_transactions: int
    snapshots: int
    tombstones: int
    incomplete_transaction: str | None
    incomplete_events: int


TransitionHook = Callable[[str, CDCEvent], None]


def ingest_records(
    records: Iterable[dict],
    destination: SQLiteDestination,
    *,
    max_transaction_events: int = 10_000,
    max_transaction_bytes: int = 64 * 1024 * 1024,
    max_transaction_disk_bytes: int | None = None,
    spill_path: str | Path | None = None,
    transition_hook: TransitionHook | None = None,
) -> IngestResult:
    """Normalize and materialize records in source order.

    Begin and row records are durably staged by the destination.  Only an end
    record applies those staged mutations and advances their source offsets.
    An input ending during a transaction intentionally leaves that transaction
    staged for recovery on a later replay.
    """

    active_txid: str | None = None
    buffer: TransactionBuffer | None = None
    committed = snapshots = tombstones = count = 0
    try:
        for line_number, record in enumerate(records, start=1):
            try:
                event = normalize_record(record)
            except (TypeError, ValueError) as exc:
                raise IngestError(f"record {line_number}: {exc}") from exc
            count += 1

            if event.kind == "begin":
                if active_txid is not None:
                    raise IngestError(
                        f"record {line_number}: transaction {event.txid!r} begins while "
                        f"transaction {active_txid!r} is still open"
                    )
                if not event.txid:
                    raise IngestError(f"record {line_number}: begin record has no transaction id")
                destination.stage(event)
                effective_spill_path = spill_path
                if effective_spill_path is None:
                    destination_path = getattr(destination, "path", None)
                    if destination_path and str(destination_path) != ":memory:":
                        effective_spill_path = f"{destination_path}.cdc-buffer.sqlite3"
                active_txid = event.txid
                buffer = TransactionBuffer(
                    max_events=max_transaction_events,
                    max_bytes=max_transaction_bytes,
                    max_disk_bytes=max_transaction_disk_bytes,
                    spill_path=effective_spill_path,
                )
                # The SQLite destination is the durable recovery log. The
                # spool only bounds this replay attempt, so discard stale data
                # left by a process that exited while spilling.
                buffer.clear()
                if transition_hook:
                    transition_hook("after_begin", event)

            elif event.kind == "row":
                if active_txid is None or event.txid != active_txid:
                    raise IngestError(
                        f"record {line_number}: row for transaction {event.txid!r} has no "
                        "matching open begin record"
                    )
                assert buffer is not None
                # Enforce capacity before making the staged destination copy.
                buffer.append(event)
                destination.stage(event)
                if transition_hook:
                    transition_hook("after_row", event)

            elif event.kind == "end":
                if active_txid is None or event.txid != active_txid:
                    raise IngestError(
                        f"record {line_number}: end for transaction {event.txid!r} has no "
                        "matching open begin record"
                    )
                assert buffer is not None
                declared_count = getattr(event, "event_count", None)
                if declared_count is not None and declared_count != len(buffer):
                    raise IngestError(
                        f"record {line_number}: transaction {active_txid!r} declared "
                        f"{declared_count} events but supplied {len(buffer)}"
                    )
                if transition_hook:
                    transition_hook("before_commit", event)
                destination.commit_transaction(active_txid, event)
                committed += 1
                if transition_hook:
                    transition_hook("after_commit", event)
                buffer.clear()
                buffer.close()
                buffer = None
                active_txid = None

            elif event.kind == "snapshot":
                if active_txid is not None:
                    raise IngestError(
                        f"record {line_number}: snapshot inside transaction {active_txid!r} "
                        "is unsupported"
                    )
                destination.apply_snapshot(event)
                snapshots += 1

            elif event.kind == "tombstone":
                if active_txid is not None:
                    raise IngestError(
                        f"record {line_number}: transport tombstone inside transaction "
                        f"{active_txid!r} is unsupported"
                    )
                destination.apply_tombstone(event)
                tombstones += 1

            else:
                raise IngestError(f"record {line_number}: unsupported normalized kind {event.kind!r}")

        return IngestResult(
            records=count,
            committed_transactions=committed,
            snapshots=snapshots,
            tombstones=tombstones,
            incomplete_transaction=active_txid,
            incomplete_events=len(buffer) if buffer is not None else 0,
        )
    finally:
        if buffer is not None:
            # Destination staging is the recovery log.  The transient bounded
            # buffer can be discarded when the process exits.
            buffer.close()


def ingest_jsonl(
    stream: TextIO,
    destination: SQLiteDestination,
    **kwargs,
) -> IngestResult:
    """Ingest UTF-8 JSON Lines records with line-numbered parse errors."""

    def records():
        for line_number, line in enumerate(stream, start=1):
            if not line.strip():
                continue
            try:
                value = json.loads(line)
            except json.JSONDecodeError as exc:
                raise IngestError(f"line {line_number}: invalid JSON: {exc.msg}") from exc
            if not isinstance(value, dict):
                raise IngestError(f"line {line_number}: each JSON Lines record must be an object")
            yield value

    return ingest_records(records(), destination, **kwargs)


def ingest_path(
    input_path: str | Path,
    destination: SQLiteDestination,
    **kwargs,
) -> IngestResult:
    with Path(input_path).open("r", encoding="utf-8") as stream:
        return ingest_jsonl(stream, destination, **kwargs)
