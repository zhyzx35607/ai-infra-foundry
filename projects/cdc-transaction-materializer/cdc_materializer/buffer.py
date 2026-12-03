"""Bounded buffering for one CDC transaction.

Events stay in memory while they are small and move to an ordered SQLite spool
once either memory threshold is crossed.  The configured event and byte limits
are checked before accepting each event, so a backpressure error never silently
drops or partially accepts the event that triggered it.
"""

from __future__ import annotations

import dataclasses
import json
import os
import sqlite3
import tempfile
from pathlib import Path
from types import SimpleNamespace
from typing import Any, Iterator, Mapping


class BackpressureError(RuntimeError):
    """Raised when a transaction exceeds its configured buffering limits."""


class BufferStorageError(RuntimeError):
    """Raised when the spool cannot be read or updated safely."""


class TransactionBuffer:
    """Collect one transaction with deterministic memory and disk bounds.

    ``max_events`` and ``max_bytes`` bound all accepted events.  The optional
    ``memory_events`` and ``memory_bytes`` tune when the buffer spills to disk;
    the defaults keep the in-memory portion bounded even for large configured
    transaction limits.  Supplying ``spill_path`` makes a spilled buffer
    restartable: reopening the same path resumes its ordered contents.

    A buffer with no explicit path creates a temporary SQLite file only after
    spilling and removes that file on :meth:`close`.
    """

    DEFAULT_MEMORY_EVENTS = 256
    DEFAULT_MEMORY_BYTES = 2 * 1024 * 1024
    _SCHEMA_VERSION = 1

    def __init__(
        self,
        max_events: int = 10_000,
        max_bytes: int = 64 * 1024 * 1024,
        spill_path: str | os.PathLike[str] | None = None,
        *,
        max_disk_bytes: int | None = None,
        memory_events: int | None = None,
        memory_bytes: int | None = None,
    ) -> None:
        self._check_limit("max_events", max_events)
        self._check_limit("max_bytes", max_bytes)
        if max_disk_bytes is None:
            max_disk_bytes = max_bytes
        self._check_limit("max_disk_bytes", max_disk_bytes)
        if memory_events is None:
            memory_events = min(self.DEFAULT_MEMORY_EVENTS, max_events)
        if memory_bytes is None:
            memory_bytes = min(self.DEFAULT_MEMORY_BYTES, max_bytes)
        self._check_limit("memory_events", memory_events)
        self._check_limit("memory_bytes", memory_bytes)

        self.max_events = max_events
        self.max_bytes = max_bytes
        # Count canonical event payload bytes written to the spool. SQLite
        # page/index overhead varies by build and is intentionally excluded so
        # backpressure remains deterministic across platforms.
        self.max_disk_bytes = max_disk_bytes
        self.memory_events = memory_events
        self.memory_bytes = memory_bytes
        self._memory: list[tuple[str, int]] = []
        self._count = 0
        self._bytes = 0
        self._explicit_path = spill_path is not None
        self._path = Path(spill_path).expanduser() if spill_path is not None else None
        self._db: sqlite3.Connection | None = None
        self._closed = False

        if self._path is not None and self._path.exists():
            self._open_spool()
            self._load_spool_stats()
            self._check_existing_limits()

    @staticmethod
    def _check_limit(name: str, value: int) -> None:
        if isinstance(value, bool) or not isinstance(value, int) or value < 1:
            raise ValueError(f"{name} must be a positive integer")

    @staticmethod
    def _payload(event: Any) -> dict[str, Any]:
        if dataclasses.is_dataclass(event) and not isinstance(event, type):
            payload = dataclasses.asdict(event)
        elif isinstance(event, Mapping):
            payload = dict(event)
        elif callable(getattr(event, "to_dict", None)):
            payload = event.to_dict()
        elif hasattr(event, "__dict__"):
            payload = vars(event)
        else:
            raise TypeError("event must be a dataclass, mapping, or expose to_dict()")
        if not isinstance(payload, dict):
            raise TypeError("event serialization must produce an object")
        return payload

    @classmethod
    def _encode(cls, event: Any) -> tuple[str, int]:
        try:
            payload = json.dumps(
                cls._payload(event),
                sort_keys=True,
                separators=(",", ":"),
                ensure_ascii=False,
                allow_nan=False,
            )
        except (TypeError, ValueError) as exc:
            raise TypeError(f"event is not JSON serializable: {exc}") from exc
        return payload, len(payload.encode("utf-8"))

    @staticmethod
    def _decode(payload: str) -> Any:
        value = json.loads(payload)
        if not isinstance(value, dict):
            raise BufferStorageError("spooled event is not a JSON object")
        try:
            from .events import CDCEvent

            return CDCEvent(**value)
        except ImportError:
            # This fallback is useful when the buffer is used independently of
            # the normalizer while bootstrapping a stream producer.
            return SimpleNamespace(**value)
        except TypeError as exc:
            raise BufferStorageError(f"spooled event schema is incompatible: {exc}") from exc

    def _ensure_open(self) -> None:
        if self._closed:
            raise RuntimeError("transaction buffer is closed")

    def _ensure_spilled(self) -> None:
        self._ensure_open()
        if self._db is not None:
            return
        if self._path is None:
            spool_dir = Path(__file__).resolve().parent
            fd, name = tempfile.mkstemp(prefix=".cdc-spool-", suffix=".sqlite3", dir=spool_dir)
            os.close(fd)
            self._path = Path(name)
        else:
            self._path.parent.mkdir(parents=True, exist_ok=True)

        try:
            self._open_spool()
            if self._memory:
                self._db.execute("BEGIN IMMEDIATE")
                try:
                    self._db.executemany(
                        "INSERT INTO events(sequence, payload, nbytes) VALUES (?, ?, ?)",
                        ((i, payload, nbytes) for i, (payload, nbytes) in enumerate(self._memory)),
                    )
                    self._db.commit()
                except Exception:
                    self._db.rollback()
                    raise
                self._memory.clear()
        except (OSError, sqlite3.Error) as exc:
            if self._db is not None:
                self._db.close()
                self._db = None
            raise BufferStorageError(f"unable to spill transaction buffer: {exc}") from exc

    def _open_spool(self) -> None:
        assert self._path is not None
        try:
            db = sqlite3.connect(str(self._path), timeout=30, isolation_level=None)
            db.execute("PRAGMA busy_timeout = 30000")
            db.execute("PRAGMA journal_mode = WAL")
            db.execute("PRAGMA synchronous = FULL")
            db.execute(
                "CREATE TABLE IF NOT EXISTS spool_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)"
            )
            db.execute(
                "CREATE TABLE IF NOT EXISTS events ("
                "sequence INTEGER PRIMARY KEY, payload TEXT NOT NULL, nbytes INTEGER NOT NULL CHECK(nbytes > 0))"
            )
            row = db.execute("SELECT value FROM spool_meta WHERE key = 'schema_version'").fetchone()
            if row is None:
                db.execute(
                    "INSERT INTO spool_meta(key, value) VALUES ('schema_version', ?)",
                    (str(self._SCHEMA_VERSION),),
                )
            elif row[0] != str(self._SCHEMA_VERSION):
                db.close()
                raise BufferStorageError(f"unsupported spool schema version: {row[0]}")
            self._db = db
        except sqlite3.Error as exc:
            raise BufferStorageError(f"unable to open transaction spool: {exc}") from exc

    def _load_spool_stats(self) -> None:
        assert self._db is not None
        row = self._db.execute("SELECT COUNT(*), COALESCE(SUM(nbytes), 0) FROM events").fetchone()
        self._count, self._bytes = int(row[0]), int(row[1])
        sequences = self._db.execute("SELECT MIN(sequence), MAX(sequence) FROM events").fetchone()
        if self._count and (sequences[0] != 0 or sequences[1] != self._count - 1):
            raise BufferStorageError("spool sequence is not contiguous")

    def _check_existing_limits(self) -> None:
        if self._count > self.max_events or self._bytes > self.max_bytes:
            raise BackpressureError(
                f"existing spool exceeds configured limits: events={self._count}/{self.max_events}, "
                f"bytes={self._bytes}/{self.max_bytes}"
            )
        if self._bytes > self.max_disk_bytes:
            raise BackpressureError(
                f"existing spool exceeds disk payload limit: bytes={self._bytes}/{self.max_disk_bytes}"
            )

    def append(self, event: Any) -> None:
        """Accept ``event`` if it fits, otherwise raise without changing state."""
        self._ensure_open()
        payload, nbytes = self._encode(event)
        if self._count + 1 > self.max_events:
            raise BackpressureError(
                f"transaction event limit reached: events={self._count + 1}/{self.max_events}"
            )
        if self._bytes + nbytes > self.max_bytes:
            raise BackpressureError(
                f"transaction byte limit reached: bytes={self._bytes + nbytes}/{self.max_bytes}"
            )

        should_spill = (
            self._db is not None
            or len(self._memory) + 1 > self.memory_events
            or sum(size for _, size in self._memory) + nbytes > self.memory_bytes
        )
        if should_spill:
            if self._bytes + nbytes > self.max_disk_bytes:
                raise BackpressureError(
                    "transaction spill payload limit reached: "
                    f"bytes={self._bytes + nbytes}/{self.max_disk_bytes}"
                )
            self._ensure_spilled()
            assert self._db is not None
            try:
                self._db.execute("BEGIN IMMEDIATE")
                self._db.execute(
                    "INSERT INTO events(sequence, payload, nbytes) VALUES (?, ?, ?)",
                    (self._count, payload, nbytes),
                )
                self._db.commit()
            except sqlite3.Error as exc:
                if self._db.in_transaction:
                    self._db.rollback()
                raise BufferStorageError(f"unable to append to transaction spool: {exc}") from exc
        else:
            self._memory.append((payload, nbytes))
        self._count += 1
        self._bytes += nbytes

    def iter_events(self) -> Iterator[Any]:
        """Iterate over an immutable snapshot of accepted events in source order."""
        self._ensure_open()
        if self._db is None:
            snapshot = [payload for payload, _ in self._memory]
        else:
            try:
                snapshot = [
                    row[0]
                    for row in self._db.execute("SELECT payload FROM events ORDER BY sequence")
                ]
            except sqlite3.Error as exc:
                raise BufferStorageError(f"unable to read transaction spool: {exc}") from exc
        return iter(self._decode(payload) for payload in snapshot)

    def clear(self) -> None:
        """Remove accepted events while keeping the buffer ready for reuse."""
        self._ensure_open()
        self._memory.clear()
        if self._db is not None:
            try:
                self._db.execute("BEGIN IMMEDIATE")
                self._db.execute("DELETE FROM events")
                self._db.commit()
            except sqlite3.Error as exc:
                if self._db.in_transaction:
                    self._db.rollback()
                raise BufferStorageError(f"unable to clear transaction spool: {exc}") from exc
        self._count = 0
        self._bytes = 0

    @property
    def byte_size(self) -> int:
        return self._bytes

    @property
    def bytes(self) -> int:
        """Alias for :attr:`byte_size`."""
        return self._bytes

    def __len__(self) -> int:
        return self._count

    @property
    def spilled(self) -> bool:
        return self._db is not None

    @property
    def spill_path(self) -> Path | None:
        return self._path

    def close(self) -> None:
        if self._closed:
            return
        if self._db is not None:
            self._db.close()
            self._db = None
        if not self._explicit_path and self._path is not None:
            for suffix in ("", "-wal", "-shm"):
                try:
                    Path(str(self._path) + suffix).unlink(missing_ok=True)
                except OSError:
                    pass
        self._closed = True

    def __enter__(self) -> "TransactionBuffer":
        self._ensure_open()
        return self

    def __exit__(self, exc_type: Any, exc: Any, traceback: Any) -> None:
        self.close()
