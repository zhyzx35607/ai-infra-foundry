"""Transactional SQLite destination for the supported CDC event subset.

Rows, event identities, checkpoints, and transaction completion live in the same
SQLite database. Transaction records are staged in short commits so an
incomplete source transaction survives process restart; destination mutations
and its final checkpoint are committed together when the source END arrives.
"""

from __future__ import annotations

import json
import sqlite3
import threading
from pathlib import Path
from typing import Any, Callable, Mapping

from .events import CDCEvent


class DestinationError(RuntimeError):
    """The destination could not safely apply a CDC event."""


def _canonical(value: Any) -> str:
    try:
        return json.dumps(
            value,
            sort_keys=True,
            separators=(",", ":"),
            ensure_ascii=False,
            allow_nan=False,
        )
    except (TypeError, ValueError) as exc:
        raise DestinationError(f"value is not valid JSON: {exc}") from exc


def _event_dict(event: CDCEvent) -> dict[str, Any]:
    """Copy only the stable event contract into the recovery log."""
    return {
        "kind": event.kind,
        "partition": dict(event.partition),
        "offset": dict(event.offset),
        "txid": event.txid,
        "order": event.order,
        "table": event.table,
        "op": event.op,
        "key": dict(event.key),
        "after": None if event.after is None else dict(event.after),
        "event_id": event.event_id,
        "event_count": getattr(event, "event_count", None),
    }


class SQLiteDestination:
    """A restart-safe, exactly-once materialization destination.

    ``stage`` durably stores BEGIN and row records without changing the public
    checkpoint. ``commit_transaction`` applies all staged mutations, records
    every event as deduplicated, updates per-partition checkpoints, and removes
    pending records in one SQLite transaction.
    """

    def __init__(
        self,
        path: str | Path,
        *,
        transaction_commit_hook: Callable[[str], None] | None = None,
    ):
        self.path = str(path)
        # Optional fault-injection hook, called after all commit writes have
        # executed but before SQLite COMMIT. A process can exit here to verify
        # WAL recovery rolls back both destination mutations and checkpoints.
        self._transaction_commit_hook = transaction_commit_hook
        self._lock = threading.RLock()
        self._conn = sqlite3.connect(
            self.path,
            timeout=30.0,
            isolation_level=None,
            check_same_thread=False,
        )
        self._conn.row_factory = sqlite3.Row
        self._conn.execute("PRAGMA foreign_keys = ON")
        self._conn.execute("PRAGMA busy_timeout = 30000")
        self._conn.execute("PRAGMA synchronous = FULL")
        # WAL is unavailable for :memory: and unnecessary there; SQLite returns
        # its effective journal mode, so this remains safe for both cases.
        self._conn.execute("PRAGMA journal_mode = WAL")
        self._initialize()

    def _initialize(self) -> None:
        self._conn.executescript(
            """
            CREATE TABLE IF NOT EXISTS materialized_rows (
                table_name TEXT NOT NULL,
                key_json TEXT NOT NULL,
                value_json TEXT NOT NULL,
                PRIMARY KEY (table_name, key_json)
            ) WITHOUT ROWID;

            CREATE TABLE IF NOT EXISTS applied_events (
                event_id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                partition_json TEXT NOT NULL,
                offset_json TEXT NOT NULL
            ) WITHOUT ROWID;

            CREATE TABLE IF NOT EXISTS source_checkpoints (
                partition_json TEXT PRIMARY KEY,
                offset_json TEXT NOT NULL,
                event_id TEXT NOT NULL
            ) WITHOUT ROWID;

            CREATE TABLE IF NOT EXISTS pending_transactions (
                txid TEXT PRIMARY KEY,
                begin_event_id TEXT NOT NULL UNIQUE,
                row_count INTEGER NOT NULL DEFAULT 0
            ) WITHOUT ROWID;

            CREATE TABLE IF NOT EXISTS pending_events (
                event_id TEXT PRIMARY KEY,
                txid TEXT NOT NULL,
                order_no INTEGER NOT NULL,
                event_json TEXT NOT NULL,
                FOREIGN KEY (txid) REFERENCES pending_transactions(txid)
                    ON DELETE CASCADE,
                UNIQUE (txid, order_no)
            ) WITHOUT ROWID;
            CREATE INDEX IF NOT EXISTS pending_events_by_tx
                ON pending_events(txid, order_no);
            """
        )

    def close(self) -> None:
        with self._lock:
            self._conn.close()

    def __enter__(self) -> "SQLiteDestination":
        return self

    def __exit__(self, exc_type: Any, exc: Any, traceback: Any) -> None:
        self.close()

    def _transaction(self):
        """Context manager for an explicit immediate SQLite transaction."""
        return _SQLiteTransaction(self._conn, self._lock)

    def _is_applied(self, event_id: str) -> bool:
        return self._conn.execute(
            "SELECT 1 FROM applied_events WHERE event_id = ?", (event_id,)
        ).fetchone() is not None

    def _mark_applied(self, data: Mapping[str, Any]) -> None:
        partition_json = _canonical(data["partition"])
        offset_json = _canonical(data["offset"])
        self._conn.execute(
            "INSERT INTO applied_events(event_id, kind, partition_json, offset_json) "
            "VALUES (?, ?, ?, ?)",
            (data["event_id"], data["kind"], partition_json, offset_json),
        )
        self._advance_checkpoint(partition_json, data["offset"], data["event_id"])

    def _advance_checkpoint(
        self, partition_json: str, offset: Mapping[str, Any], event_id: str
    ) -> None:
        old = self._conn.execute(
            "SELECT offset_json FROM source_checkpoints WHERE partition_json = ?",
            (partition_json,),
        ).fetchone()
        if old is not None:
            old_offset = json.loads(old["offset_json"])
            relation = _offset_relation(old_offset, offset)
            if relation is None:
                raise DestinationError(
                    "cannot determine source offset order between "
                    f"{old_offset!r} and {dict(offset)!r}"
                )
            if relation == 1:
                raise DestinationError(
                    f"refusing checkpoint regression from {old_offset!r} to {dict(offset)!r}"
                )
        self._conn.execute(
            "INSERT INTO source_checkpoints(partition_json, offset_json, event_id) "
            "VALUES (?, ?, ?) ON CONFLICT(partition_json) DO UPDATE SET "
            "offset_json=excluded.offset_json, event_id=excluded.event_id",
            (partition_json, _canonical(offset), event_id),
        )

    def checkpoint(self, partition: Mapping[str, Any]) -> dict[str, Any] | None:
        """Return the committed source offset for a canonical source partition."""
        with self._lock:
            row = self._conn.execute(
                "SELECT offset_json FROM source_checkpoints WHERE partition_json = ?",
                (_canonical(partition),),
            ).fetchone()
        return None if row is None else json.loads(row["offset_json"])

    def stage(self, event: CDCEvent) -> bool:
        """Persist a BEGIN or row event; return false for an already-seen event.

        Staged records deliberately do not enter ``applied_events`` and cannot
        move a public checkpoint. Their event IDs and payloads are nevertheless
        durable, making a restart/replay idempotent.
        """
        if event.kind not in ("begin", "row"):
            raise DestinationError(f"cannot stage event kind {event.kind!r}")
        if not event.event_id:
            raise DestinationError("event_id must be non-empty")
        data = _event_dict(event)
        encoded = _canonical(data)
        with self._transaction():
            if self._is_applied(event.event_id):
                return False
            prior = self._conn.execute(
                "SELECT txid, event_json FROM pending_events WHERE event_id = ?",
                (event.event_id,),
            ).fetchone()
            if prior is not None:
                if prior["txid"] != event.txid or prior["event_json"] != encoded:
                    raise DestinationError(
                        f"event identity {event.event_id!r} was reused with different content"
                    )
                return False

            if event.kind == "begin":
                if not event.txid:
                    raise DestinationError("BEGIN event requires a transaction id")
                existing = self._conn.execute(
                    "SELECT begin_event_id FROM pending_transactions WHERE txid = ?",
                    (event.txid,),
                ).fetchone()
                if existing is not None:
                    if existing["begin_event_id"] != event.event_id:
                        raise DestinationError(
                            f"transaction {event.txid!r} has more than one BEGIN event"
                        )
                    return False
                self._conn.execute(
                    "INSERT INTO pending_transactions(txid, begin_event_id, row_count) "
                    "VALUES (?, ?, 0)",
                    (event.txid, event.event_id),
                )
                self._conn.execute(
                    "INSERT INTO pending_events(event_id, txid, order_no, event_json) "
                    "VALUES (?, ?, -1, ?)",
                    (event.event_id, event.txid, encoded),
                )
                return True

            if not event.txid:
                raise DestinationError("row event requires a transaction id")
            if event.order is None or isinstance(event.order, bool) or event.order < 0:
                raise DestinationError("transaction row requires a non-negative total_order")
            tx = self._conn.execute(
                "SELECT row_count FROM pending_transactions WHERE txid = ?", (event.txid,)
            ).fetchone()
            if tx is None:
                raise DestinationError(
                    f"row for transaction {event.txid!r} arrived before its BEGIN"
                )
            last = self._conn.execute(
                "SELECT order_no FROM pending_events WHERE txid = ? AND order_no >= 0 "
                "ORDER BY order_no DESC LIMIT 1",
                (event.txid,),
            ).fetchone()
            if last is not None and event.order <= last["order_no"]:
                raise DestinationError(
                    f"transaction {event.txid!r} row order {event.order} is not strictly "
                    f"after {last['order_no']}"
                )
            self._conn.execute(
                "INSERT INTO pending_events(event_id, txid, order_no, event_json) "
                "VALUES (?, ?, ?, ?)",
                (event.event_id, event.txid, event.order, encoded),
            )
            self._conn.execute(
                "UPDATE pending_transactions SET row_count = row_count + 1 WHERE txid = ?",
                (event.txid,),
            )
            return True

    def commit_transaction(self, txid: str, end_event: CDCEvent) -> None:
        """Apply a complete source transaction and checkpoint it atomically."""
        if end_event.kind != "end":
            raise DestinationError("commit_transaction requires an END event")
        if not txid or end_event.txid != txid:
            raise DestinationError("END transaction id does not match the active transaction")
        if not end_event.event_id:
            raise DestinationError("END event_id must be non-empty")
        end_data = _event_dict(end_event)
        with self._transaction():
            if self._is_applied(end_event.event_id):
                return
            tx = self._conn.execute(
                "SELECT begin_event_id, row_count FROM pending_transactions WHERE txid = ?",
                (txid,),
            ).fetchone()
            if tx is None:
                raise DestinationError(f"END for unknown or incomplete transaction {txid!r}")
            expected_count = end_data.get("event_count")
            if expected_count is not None:
                if isinstance(expected_count, bool) or not isinstance(expected_count, int):
                    raise DestinationError("END event_count must be an integer")
                if expected_count != tx["row_count"]:
                    raise DestinationError(
                        f"transaction {txid!r} declares {expected_count} row events, "
                        f"but {tx['row_count']} were staged"
                    )
            pending = self._conn.execute(
                "SELECT event_json FROM pending_events WHERE txid = ? ORDER BY order_no",
                (txid,),
            ).fetchall()
            if not pending or json.loads(pending[0]["event_json"])["kind"] != "begin":
                raise DestinationError(f"transaction {txid!r} has no durable BEGIN")
            for stored in pending:
                data = json.loads(stored["event_json"])
                if data["kind"] == "row":
                    self._apply_mutation(data)
                self._mark_applied(data)
            self._mark_applied(end_data)
            self._conn.execute("DELETE FROM pending_transactions WHERE txid = ?", (txid,))
            if self._transaction_commit_hook is not None:
                self._transaction_commit_hook(txid)

    def apply_snapshot(self, event: CDCEvent) -> None:
        """Atomically apply a snapshot row, its event identity, and checkpoint."""
        if event.kind != "snapshot":
            raise DestinationError("apply_snapshot requires a snapshot event")
        self._apply_single_mutation(event)

    def apply_tombstone(self, event: CDCEvent) -> None:
        """Record a transport tombstone without treating it as a row deletion."""
        if event.kind != "tombstone":
            raise DestinationError("apply_tombstone requires a tombstone event")
        if not event.event_id:
            raise DestinationError("event_id must be non-empty")
        data = _event_dict(event)
        with self._transaction():
            if self._is_applied(event.event_id):
                return
            self._mark_applied(data)

    def _apply_single_mutation(self, event: CDCEvent) -> None:
        if not event.event_id:
            raise DestinationError("event_id must be non-empty")
        data = _event_dict(event)
        with self._transaction():
            if self._is_applied(event.event_id):
                return
            self._apply_mutation(data)
            self._mark_applied(data)

    def _apply_mutation(self, data: Mapping[str, Any]) -> None:
        table = data.get("table")
        key = data.get("key")
        op = data.get("op")
        if not isinstance(table, str) or not table:
            raise DestinationError("row mutation requires a non-empty table name")
        if not isinstance(key, dict) or not key:
            raise DestinationError("row mutation requires a non-empty primary key object")
        key_json = _canonical(key)
        if op == "d":
            self._conn.execute(
                "DELETE FROM materialized_rows WHERE table_name = ? AND key_json = ?",
                (table, key_json),
            )
            return
        if op not in ("c", "u", "r"):
            raise DestinationError(f"unsupported row operation {op!r}")
        after = data.get("after")
        if not isinstance(after, dict):
            raise DestinationError(f"operation {op!r} requires an after object")
        self._conn.execute(
            "INSERT INTO materialized_rows(table_name, key_json, value_json) "
            "VALUES (?, ?, ?) ON CONFLICT(table_name, key_json) DO UPDATE SET "
            "value_json=excluded.value_json",
            (table, key_json, _canonical(after)),
        )

    def inspect(self) -> dict[str, Any]:
        """Return a deterministic, JSON-serializable view of destination state."""
        with self._lock:
            rows = self._conn.execute(
                "SELECT table_name, key_json, value_json FROM materialized_rows "
                "ORDER BY table_name, key_json"
            ).fetchall()
            checkpoints = self._conn.execute(
                "SELECT partition_json, offset_json, event_id FROM source_checkpoints "
                "ORDER BY partition_json"
            ).fetchall()
            pending = self._conn.execute(
                "SELECT tx.txid, tx.row_count, tx.begin_event_id, "
                "COUNT(ev.event_id) AS event_count FROM pending_transactions AS tx "
                "LEFT JOIN pending_events AS ev ON ev.txid = tx.txid "
                "GROUP BY tx.txid, tx.row_count, tx.begin_event_id ORDER BY tx.txid"
            ).fetchall()
            dedup_count = self._conn.execute(
                "SELECT COUNT(*) AS n FROM applied_events"
            ).fetchone()["n"]
        return {
            "rows": [
                {
                    "table": row["table_name"],
                    "key": json.loads(row["key_json"]),
                    "value": json.loads(row["value_json"]),
                }
                for row in rows
            ],
            "checkpoints": [
                {
                    "partition": json.loads(row["partition_json"]),
                    "offset": json.loads(row["offset_json"]),
                    "event_id": row["event_id"],
                }
                for row in checkpoints
            ],
            "pending_transactions": [dict(row) for row in pending],
            "applied_event_count": dedup_count,
        }


def _offset_relation(old: Mapping[str, Any], new: Mapping[str, Any]) -> int | None:
    """Return 1 if new is behind old, -1 if ahead, 0 if equal, else None.

    Offsets are source-specific maps. This catches common numeric/lexical
    regressions while leaving opaque, incomparable cursor formats to the source
    normalizer's stream-order validation.
    """
    if _canonical(old) == _canonical(new):
        return 0
    if set(old) != set(new):
        return None
    comparisons: list[int] = []
    for key in old:
        left, right = old[key], new[key]
        if type(left) is not type(right) or not isinstance(left, (int, float, str)):
            return None
        try:
            comparisons.append((right > left) - (right < left))
        except TypeError:
            return None
    if all(value == 0 for value in comparisons):
        return 0
    if any(value < 0 for value in comparisons) and any(value > 0 for value in comparisons):
        return None
    return -1 if all(value >= 0 for value in comparisons) else 1


class _SQLiteTransaction:
    def __init__(self, connection: sqlite3.Connection, lock: threading.RLock):
        self.connection = connection
        self.lock = lock

    def __enter__(self) -> None:
        self.lock.acquire()
        try:
            self.connection.execute("BEGIN IMMEDIATE")
        except BaseException:
            self.lock.release()
            raise

    def __exit__(self, exc_type: Any, exc: Any, traceback: Any) -> bool:
        try:
            if exc_type is None:
                self.connection.execute("COMMIT")
            else:
                self.connection.execute("ROLLBACK")
        finally:
            self.lock.release()
        return False
