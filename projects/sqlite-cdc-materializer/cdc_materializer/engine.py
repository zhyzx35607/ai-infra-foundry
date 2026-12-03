"""Transactional JSONL CDC materializer backed by SQLite.

The wire format is deliberately small and strict. Every record has
``version: 1``, ``type``, ``partition`` and ``txid``; ``begin`` additionally
has a positive integer ``offset``. An ``insert`` carries ``table`` and a
``values`` object, an ``update`` carries ``table``, ``set`` and ``where``
objects, and a ``delete`` carries ``table`` and ``where``. A ``commit`` closes
the source transaction. Values are always bound as SQL parameters; table and
column names are restricted to simple identifiers and quoted.

Records are staged durably as they arrive. A source transaction changes target
rows, the committed partition offset, and the replay ledger in one SQLite
transaction. Offsets begin at 1 and must be contiguous per partition. The
ledger stores a digest of the entire canonical record sequence (including the
commit record), so exact old deliveries are suppressed while changed replays
are rejected.
"""

from __future__ import annotations

import hashlib
import json
import math
import re
import sqlite3
import threading
from collections.abc import Mapping
from pathlib import Path
from typing import Any, Iterable


class CDCError(Exception):
    """Base class for protocol and materialization failures."""


class ProtocolError(CDCError):
    """A record is malformed or violates the JSONL envelope."""


class ValidationError(ProtocolError):
    """A record contains an unsupported identifier or value."""


class GapError(CDCError):
    """A source transaction skipped the next expected partition offset."""


class ReplayConflictError(CDCError):
    """An old or duplicate transaction does not match the committed ledger."""


class StagingLimitError(CDCError):
    """Adding a record would exceed the configured durable staging limit."""


class TransactionStateError(CDCError):
    """A record does not match the in-flight transaction for its partition."""


_IDENTIFIER = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
_PARTITION_MAX = 512
_TXID_MAX = 512
_SCHEMA_VERSION = 1


def _canonical(record: Mapping[str, Any]) -> str:
    try:
        return json.dumps(
            record,
            ensure_ascii=False,
            sort_keys=True,
            separators=(",", ":"),
            allow_nan=False,
        )
    except (TypeError, ValueError) as exc:
        raise ValidationError(f"record is not canonical JSON: {exc}") from exc


def _quote_identifier(identifier: str) -> str:
    if not isinstance(identifier, str) or not _IDENTIFIER.fullmatch(identifier):
        raise ValidationError(f"invalid SQL identifier: {identifier!r}")
    if identifier.startswith("__cdc_"):
        raise ValidationError("the __cdc_ namespace is reserved")
    return '"' + identifier + '"'


def _validate_mapping(value: Any, label: str, *, nonempty: bool = True) -> dict[str, Any]:
    if not isinstance(value, Mapping):
        raise ValidationError(f"{label} must be a JSON object")
    if nonempty and not value:
        raise ValidationError(f"{label} must not be empty")
    result: dict[str, Any] = {}
    for key, item in value.items():
        _quote_identifier(key)
        if isinstance(item, (dict, list)):
            raise ValidationError(f"{label}[{key!r}] must be a SQLite scalar")
        if item is not None and not isinstance(item, (str, int, float, bool)):
            raise ValidationError(f"{label}[{key!r}] must be a JSON scalar")
        if isinstance(item, float) and not math.isfinite(item):
            raise ValidationError(f"{label}[{key!r}] must be finite")
        result[key] = item
    return result


def _clean_text(value: Any, field: str, max_length: int) -> str:
    if not isinstance(value, str) or not value or len(value) > max_length:
        raise ValidationError(f"{field} must be a nonempty string of at most {max_length} characters")
    if any(ord(char) < 0x20 for char in value):
        raise ValidationError(f"{field} must not contain control characters")
    return value


class Engine:
    """Apply version 1 JSONL source transactions to a SQLite database.

    ``max_staged_bytes`` bounds the total canonical UTF-8 bytes of all
    incomplete transactions. A pending transaction survives process restart.
    Calling :meth:`resume` returns the pending state; callers then continue
    feeding the remaining records. Repeating a matching ``begin`` also lets a
    producer replay the already-staged transaction prefix after a restart.
    """

    def __init__(self, db_path: str | Path, max_staged_bytes: int = 16 * 1024 * 1024):
        if isinstance(max_staged_bytes, bool) or not isinstance(max_staged_bytes, int) or max_staged_bytes <= 0:
            raise ValueError("max_staged_bytes must be a positive integer")
        self.db_path = str(db_path)
        if self.db_path != ":memory:":
            Path(self.db_path).expanduser().resolve().parent.mkdir(parents=True, exist_ok=True)
        self.max_staged_bytes = max_staged_bytes
        self._lock = threading.RLock()
        self._conn = sqlite3.connect(self.db_path, timeout=30, isolation_level=None, check_same_thread=False)
        self._conn.row_factory = sqlite3.Row
        self._conn.execute("PRAGMA busy_timeout = 30000")
        self._conn.execute("PRAGMA foreign_keys = ON")
        if self.db_path != ":memory:":
            self._conn.execute("PRAGMA journal_mode = WAL")
            self._conn.execute("PRAGMA synchronous = FULL")
        self._initialize()

    def _initialize(self) -> None:
        with self._lock:
            self._conn.execute(
                "CREATE TABLE IF NOT EXISTS __cdc_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)"
            )
            self._conn.execute(
                "CREATE TABLE IF NOT EXISTS __cdc_offsets "
                "(partition TEXT PRIMARY KEY, offset INTEGER NOT NULL CHECK(offset >= 0))"
            )
            self._conn.execute(
                "CREATE TABLE IF NOT EXISTS __cdc_transactions ("
                "partition TEXT NOT NULL, source_offset INTEGER NOT NULL CHECK(source_offset >= 1), "
                "txid TEXT NOT NULL, digest TEXT NOT NULL, "
                "PRIMARY KEY(partition, source_offset), UNIQUE(partition, txid))"
            )
            self._conn.execute(
                "CREATE TABLE IF NOT EXISTS __cdc_staging ("
                "partition TEXT PRIMARY KEY, source_offset INTEGER NOT NULL, txid TEXT NOT NULL, "
                "records TEXT NOT NULL, byte_count INTEGER NOT NULL CHECK(byte_count >= 0), "
                "is_replay INTEGER NOT NULL CHECK(is_replay IN (0, 1)), "
                "replay_cursor INTEGER NOT NULL DEFAULT 0 CHECK(replay_cursor >= 0))"
            )
            row = self._conn.execute("SELECT value FROM __cdc_meta WHERE key = 'schema_version'").fetchone()
            if row is None:
                self._conn.execute(
                    "INSERT INTO __cdc_meta(key, value) VALUES ('schema_version', ?)",
                    (str(_SCHEMA_VERSION),),
                )
            elif row["value"] != str(_SCHEMA_VERSION):
                raise CDCError(f"unsupported database schema version: {row['value']}")

    def close(self) -> None:
        with self._lock:
            self._conn.close()

    def __enter__(self) -> "Engine":
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.close()

    def apply_jsonl_line(self, line: str) -> dict[str, Any]:
        """Parse and apply one JSONL record, returning its processing status."""
        if not isinstance(line, str) or not line.strip():
            raise ProtocolError("JSONL record must be a nonempty line")

        def reject_constant(token: str) -> None:
            raise ValueError(f"non-standard JSON number {token}")

        try:
            record = json.loads(line, parse_constant=reject_constant)
        except (json.JSONDecodeError, ValueError) as exc:
            raise ProtocolError(f"invalid JSONL record: {exc}") from exc
        if not isinstance(record, dict):
            raise ProtocolError("each JSONL record must be a JSON object")
        return self.apply_record(record)

    def apply_jsonl(self, lines: Iterable[str]) -> list[dict[str, Any]]:
        """Apply an iterable of JSONL lines in order."""
        return [self.apply_jsonl_line(line) for line in lines]

    def apply_record(self, record: dict[str, Any]) -> dict[str, Any]:
        """Validate and apply one decoded protocol record."""
        normalized = self._normalize_record(record)
        record_type = normalized["type"]
        if record_type == "begin":
            return self._begin(normalized)
        if record_type == "commit":
            return self._commit(normalized)
        return self._stage_operation(normalized)

    def _normalize_record(self, record: Any) -> dict[str, Any]:
        if not isinstance(record, Mapping):
            raise ProtocolError("record must be a JSON object")
        if "version" not in record or type(record.get("version")) is not int:
            raise ProtocolError("record version must be integer 1")
        if record["version"] != 1:
            raise ProtocolError(f"unsupported record version: {record['version']!r}")
        record_type = record.get("type")
        if record_type not in {"begin", "insert", "update", "delete", "commit"}:
            raise ProtocolError(f"unknown record type: {record_type!r}")
        common = {"version", "type", "partition", "txid"}
        fields = {
            "begin": common | {"offset"},
            "insert": common | {"table", "values"},
            "update": common | {"table", "set", "where"},
            "delete": common | {"table", "where"},
            "commit": common,
        }[record_type]
        if set(record) != fields:
            missing = sorted(fields - set(record))
            extra = sorted(set(record) - fields)
            raise ProtocolError(f"invalid {record_type} fields (missing={missing}, extra={extra})")
        partition = _clean_text(record["partition"], "partition", _PARTITION_MAX)
        txid = _clean_text(record["txid"], "txid", _TXID_MAX)
        normalized: dict[str, Any] = {
            "version": 1,
            "type": record_type,
            "partition": partition,
            "txid": txid,
        }
        if record_type == "begin":
            offset = record["offset"]
            if type(offset) is not int or offset < 1:
                raise ValidationError("begin offset must be a positive integer")
            normalized["offset"] = offset
        elif record_type in {"insert", "update", "delete"}:
            table = record["table"]
            _quote_identifier(table)
            normalized["table"] = table
            if record_type == "insert":
                normalized["values"] = _validate_mapping(record["values"], "values")
            elif record_type == "update":
                normalized["set"] = _validate_mapping(record["set"], "set")
                normalized["where"] = _validate_mapping(record["where"], "where")
            else:
                normalized["where"] = _validate_mapping(record["where"], "where")
        # Canonicalization rejects non-string map keys and non-JSON values even
        # when apply_record() is used directly rather than through json.loads.
        _canonical(normalized)
        return normalized

    @staticmethod
    def _result(status: str, partition: str, offset: int, txid: str, **extra: Any) -> dict[str, Any]:
        return {"status": status, "partition": partition, "offset": offset, "txid": txid, **extra}

    def _staged_bytes(self) -> int:
        row = self._conn.execute("SELECT COALESCE(SUM(byte_count), 0) AS n FROM __cdc_staging").fetchone()
        return int(row["n"])

    def _check_staging_limit(self, additional: int) -> None:
        if self._staged_bytes() + additional > self.max_staged_bytes:
            raise StagingLimitError(
                f"staging {additional} bytes would exceed max_staged_bytes={self.max_staged_bytes}"
            )

    def _begin(self, record: dict[str, Any]) -> dict[str, Any]:
        partition, offset, txid = record["partition"], record["offset"], record["txid"]
        canonical = _canonical(record)
        byte_count = len(canonical.encode("utf-8")) + 1
        resumed = False
        with self._lock:
            self._conn.execute("BEGIN IMMEDIATE")
            try:
                stage = self._conn.execute(
                    "SELECT * FROM __cdc_staging WHERE partition = ?", (partition,)
                ).fetchone()
                if stage is not None:
                    records = json.loads(stage["records"])
                    if stage["txid"] == txid and stage["source_offset"] == offset and records[0] == record:
                        # On a restart, let a producer resend the already-staged
                        # prefix from its matching begin record. Subsequent
                        # records are compared before any are appended.
                        self._conn.execute(
                            "UPDATE __cdc_staging SET replay_cursor = 1 WHERE partition = ?", (partition,)
                        )
                        resumed = True
                        self._conn.execute("COMMIT")
                        return self._result("staged", partition, offset, txid, resumed=True)
                    raise TransactionStateError(
                        f"partition {partition!r} already has staged transaction "
                        f"{stage['txid']!r} at offset {stage['source_offset']}"
                    )

                current_row = self._conn.execute(
                    "SELECT offset FROM __cdc_offsets WHERE partition = ?", (partition,)
                ).fetchone()
                current = int(current_row["offset"]) if current_row else 0
                is_replay = False
                if offset == current + 1:
                    prior_txid = self._conn.execute(
                        "SELECT source_offset FROM __cdc_transactions WHERE partition = ? AND txid = ?",
                        (partition, txid),
                    ).fetchone()
                    if prior_txid is not None:
                        raise ReplayConflictError(
                            f"transaction id {txid!r} was already committed at offset {prior_txid['source_offset']}"
                        )
                elif offset > current + 1:
                    raise GapError(
                        f"partition {partition!r} expected offset {current + 1}, received {offset}"
                    )
                else:
                    prior = self._conn.execute(
                        "SELECT txid FROM __cdc_transactions WHERE partition = ? AND source_offset = ?",
                        (partition, offset),
                    ).fetchone()
                    if prior is None or prior["txid"] != txid:
                        actual = prior["txid"] if prior is not None else None
                        raise ReplayConflictError(
                            f"offset {offset} for partition {partition!r} is not a known transaction "
                            f"with txid {txid!r} (ledger has {actual!r})"
                        )
                    is_replay = True

                self._check_staging_limit(byte_count)
                self._conn.execute(
                    "INSERT INTO __cdc_staging "
                    "(partition, source_offset, txid, records, byte_count, is_replay, replay_cursor) "
                    "VALUES (?, ?, ?, ?, ?, ?, 0)",
                    (partition, offset, txid, json.dumps([record], ensure_ascii=False, separators=(",", ":")), byte_count, int(is_replay)),
                )
                self._conn.execute("COMMIT")
            except Exception:
                if self._conn.in_transaction:
                    self._conn.execute("ROLLBACK")
                raise
        return self._result("staged", partition, offset, txid, resumed=resumed)

    def _stage_operation(self, record: dict[str, Any]) -> dict[str, Any]:
        partition, txid = record["partition"], record["txid"]
        canonical = _canonical(record)
        canonical_bytes = len(canonical.encode("utf-8")) + 1
        with self._lock:
            self._conn.execute("BEGIN IMMEDIATE")
            try:
                stage = self._conn.execute(
                    "SELECT * FROM __cdc_staging WHERE partition = ?", (partition,)
                ).fetchone()
                if stage is None:
                    raise TransactionStateError(f"partition {partition!r} has no staged transaction")
                if stage["txid"] != txid:
                    raise TransactionStateError(
                        f"record txid {txid!r} does not match staged txid {stage['txid']!r}"
                    )
                records = json.loads(stage["records"])
                replay_cursor = int(stage["replay_cursor"])
                if replay_cursor > 0 and replay_cursor < len(records):
                    if records[replay_cursor] != record:
                        raise ReplayConflictError(
                            f"resumed transaction {txid!r} differs at staged record {replay_cursor + 1}"
                        )
                    replay_cursor += 1
                    self._conn.execute(
                        "UPDATE __cdc_staging SET replay_cursor = ? WHERE partition = ?",
                        (replay_cursor, partition),
                    )
                else:
                    self._check_staging_limit(canonical_bytes)
                    records.append(record)
                    encoded = json.dumps(records, ensure_ascii=False, separators=(",", ":"))
                    self._conn.execute(
                        "UPDATE __cdc_staging SET records = ?, byte_count = byte_count + ?, replay_cursor = 0 "
                        "WHERE partition = ?",
                        (encoded, canonical_bytes, partition),
                    )
                self._conn.execute("COMMIT")
                offset = int(stage["source_offset"])
            except Exception:
                if self._conn.in_transaction:
                    self._conn.execute("ROLLBACK")
                raise
        return self._result("staged", partition, offset, txid)

    def _commit(self, record: dict[str, Any]) -> dict[str, Any]:
        partition, txid = record["partition"], record["txid"]
        commit_canonical = _canonical(record)
        conflict: ReplayConflictError | None = None
        result: dict[str, Any] | None = None
        with self._lock:
            self._conn.execute("BEGIN IMMEDIATE")
            try:
                stage = self._conn.execute(
                    "SELECT * FROM __cdc_staging WHERE partition = ?", (partition,)
                ).fetchone()
                if stage is None:
                    raise TransactionStateError(f"partition {partition!r} has no staged transaction")
                if stage["txid"] != txid:
                    raise TransactionStateError(
                        f"commit txid {txid!r} does not match staged txid {stage['txid']!r}"
                    )
                records = json.loads(stage["records"])
                replay_cursor = int(stage["replay_cursor"])
                if replay_cursor > 0 and replay_cursor < len(records):
                    raise ReplayConflictError(
                        f"resumed transaction {txid!r} ended before its staged prefix was replayed"
                    )
                digest = hashlib.sha256(
                    ("\n".join(_canonical(item) for item in records + [record])).encode("utf-8")
                ).hexdigest()
                offset = int(stage["source_offset"])
                if stage["is_replay"]:
                    prior = self._conn.execute(
                        "SELECT digest FROM __cdc_transactions WHERE partition = ? AND source_offset = ? AND txid = ?",
                        (partition, offset, txid),
                    ).fetchone()
                    if prior is None or prior["digest"] != digest:
                        # Clear the unusable replay stage atomically so a valid
                        # delivery can be retried without an operator edit.
                        self._conn.execute("DELETE FROM __cdc_staging WHERE partition = ?", (partition,))
                        self._conn.execute("COMMIT")
                        conflict = ReplayConflictError(
                            f"replay for partition {partition!r} offset {offset} does not match committed transaction"
                        )
                    else:
                        self._conn.execute("DELETE FROM __cdc_staging WHERE partition = ?", (partition,))
                        self._conn.execute("COMMIT")
                        result = self._result("duplicate", partition, offset, txid)
                else:
                    current_row = self._conn.execute(
                        "SELECT offset FROM __cdc_offsets WHERE partition = ?", (partition,)
                    ).fetchone()
                    current = int(current_row["offset"]) if current_row else 0
                    if offset != current + 1:
                        raise GapError(
                            f"partition {partition!r} expected offset {current + 1}, staged offset is {offset}"
                        )
                    for operation in records[1:]:
                        self._apply_sql_operation(operation)
                    self._conn.execute(
                        "INSERT INTO __cdc_transactions(partition, source_offset, txid, digest) VALUES (?, ?, ?, ?)",
                        (partition, offset, txid, digest),
                    )
                    self._conn.execute(
                        "INSERT INTO __cdc_offsets(partition, offset) VALUES (?, ?) "
                        "ON CONFLICT(partition) DO UPDATE SET offset = excluded.offset",
                        (partition, offset),
                    )
                    self._conn.execute("DELETE FROM __cdc_staging WHERE partition = ?", (partition,))
                    self._conn.execute("COMMIT")
                    result = self._result("committed", partition, offset, txid)
            except Exception:
                if self._conn.in_transaction:
                    self._conn.execute("ROLLBACK")
                raise
        if conflict is not None:
            raise conflict
        assert result is not None
        return result

    def _apply_sql_operation(self, record: dict[str, Any]) -> None:
        kind = record["type"]
        table = _quote_identifier(record["table"])
        if kind == "insert":
            values = _validate_mapping(record["values"], "values")
            columns = list(values)
            sql = (
                f"INSERT INTO {table} ({', '.join(_quote_identifier(column) for column in columns)}) "
                f"VALUES ({', '.join('?' for _ in columns)})"
            )
            self._conn.execute(sql, tuple(values[column] for column in columns))
            return
        if kind == "update":
            assignments = _validate_mapping(record["set"], "set")
            where = _validate_mapping(record["where"], "where")
            set_sql = ", ".join(f"{_quote_identifier(column)} = ?" for column in assignments)
            where_sql = " AND ".join(f"{_quote_identifier(column)} IS ?" for column in where)
            params = tuple(assignments.values()) + tuple(where.values())
            self._conn.execute(f"UPDATE {table} SET {set_sql} WHERE {where_sql}", params)
            return
        if kind == "delete":
            where = _validate_mapping(record["where"], "where")
            where_sql = " AND ".join(f"{_quote_identifier(column)} IS ?" for column in where)
            self._conn.execute(f"DELETE FROM {table} WHERE {where_sql}", tuple(where.values()))
            return
        raise ProtocolError(f"cannot apply record type {kind!r} as SQL")

    def inspect(self) -> dict[str, Any]:
        """Return committed offsets and incomplete durable transaction stages."""
        with self._lock:
            offsets = {
                row["partition"]: int(row["offset"])
                for row in self._conn.execute("SELECT partition, offset FROM __cdc_offsets ORDER BY partition")
            }
            staged = [
                {
                    "partition": row["partition"],
                    "offset": int(row["source_offset"]),
                    "txid": row["txid"],
                    "bytes": int(row["byte_count"]),
                    "record_count": len(json.loads(row["records"])),
                }
                for row in self._conn.execute(
                    "SELECT partition, source_offset, txid, byte_count, records "
                    "FROM __cdc_staging ORDER BY partition"
                )
            ]
            staged_bytes = sum(item["bytes"] for item in staged)
        return {
            "offsets": offsets,
            "staged": staged,
            "staged_bytes": staged_bytes,
            "max_staged_bytes": self.max_staged_bytes,
        }

    def resume(self) -> dict[str, Any]:
        """Report durable pending transactions for the caller to continue."""
        return self.inspect()
