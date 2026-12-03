"""Bounded streaming parser for schema-v1 JSONL thread traces."""

from __future__ import annotations

import json
from collections.abc import Iterator
from dataclasses import dataclass
from typing import BinaryIO

SCHEMA_VERSION = 1
DEFAULT_MAX_RECORD_BYTES = 64 * 1024
VALID_EVENTS = {
    "thread_start",
    "thread_end",
    "run",
    "acquire",
    "release",
    "runnable",
    "scheduled",
    "blocked",
}


@dataclass(frozen=True, slots=True)
class Event:
    timestamp_ns: int
    thread_id: int
    event: str
    code_region: str | None = None


@dataclass(slots=True)
class ParseResult:
    events: list[Event]
    diagnostics: list[dict[str, object]]
    bytes_read: int
    truncated: bool = False
    diagnostics_dropped: int = 0


def _diag(code: str, line: int, detail: str) -> dict[str, object]:
    return {"code": code, "line": line, "detail": detail}


def _unique_object(pairs: list[tuple[str, object]]) -> dict[str, object]:
    """Reject duplicate keys instead of silently taking the final value."""
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate field: {key}")
        result[key] = value
    return result


def _reject_constant(value: str) -> None:
    raise ValueError(f"non-standard JSON constant: {value}")


def _bounded_lines(stream: BinaryIO, max_bytes: int, record_limit: int) -> Iterator[tuple[int, bytes | None, bool, int]]:
    """Yield records without reading or retaining beyond either configured bound."""
    consumed = 0
    line_number = 0
    while consumed < max_bytes:
        remaining = max_bytes - consumed
        before = consumed
        chunk = stream.readline(min(record_limit + 1, remaining))
        if not chunk:
            return
        consumed += len(chunk)
        line_number += 1
        complete = chunk.endswith(b"\n")
        if len(chunk) > record_limit or (len(chunk) > remaining):
            while not complete and consumed < max_bytes:
                tail = stream.readline(min(4096, max_bytes - consumed))
                if not tail:
                    break
                consumed += len(tail)
                complete = tail.endswith(b"\n")
            yield line_number, None, False, consumed - before
        else:
            yield line_number, chunk, complete, consumed - before
        if not complete:
            return


def parse_jsonl(
    stream: BinaryIO,
    *,
    max_bytes: int = 16 * 1024 * 1024,
    max_events: int = 1_000_000,
    max_record_bytes: int = DEFAULT_MAX_RECORD_BYTES,
    max_diagnostics: int = 100,
) -> ParseResult:
    """Parse JSONL incrementally with byte, record, event, and diagnostic caps."""
    if min(max_bytes, max_events, max_record_bytes, max_diagnostics) < 0:
        raise ValueError("limits must be non-negative")
    events: list[Event] = []
    diagnostics: list[dict[str, object]] = []
    bytes_read = 0
    previous_timestamp: int | None = None
    truncated = False
    diagnostics_dropped = 0

    def add_diagnostic(item: dict[str, object]) -> None:
        nonlocal diagnostics_dropped
        if len(diagnostics) < max_diagnostics:
            diagnostics.append(item)
        else:
            diagnostics_dropped += 1

    for line_number, raw, _, consumed in _bounded_lines(stream, max_bytes, max_record_bytes):
        bytes_read += consumed
        if raw is None:
            add_diagnostic(_diag("record_too_large", line_number, f"record exceeds {max_record_bytes} bytes"))
            continue
        try:
            text = raw.decode("utf-8")
            value = json.loads(
                text,
                object_pairs_hook=_unique_object,
                parse_constant=_reject_constant,
            )
            if not isinstance(value, dict):
                raise TypeError("record must be a JSON object")
            allowed = {"schema_version", "timestamp_ns", "thread_id", "event", "code_region"}
            unknown = set(value) - allowed
            if unknown:
                raise ValueError(f"unknown fields: {', '.join(sorted(unknown))}")
            version = value.get("schema_version")
            timestamp = value.get("timestamp_ns")
            thread_id = value.get("thread_id")
            kind = value.get("event")
            region = value.get("code_region")
            if type(version) is not int or version != SCHEMA_VERSION:
                add_diagnostic(_diag("unsupported_schema_version", line_number, f"schema_version must be {SCHEMA_VERSION}"))
                continue
            if type(timestamp) is not int or not 0 <= timestamp <= 2**64 - 1:
                raise ValueError("timestamp_ns must be an unsigned 64-bit integer")
            if type(thread_id) is not int or not 0 <= thread_id <= 2**64 - 1:
                raise ValueError("thread_id must be an unsigned 64-bit integer")
            if kind not in VALID_EVENTS:
                raise ValueError(f"event must be one of {', '.join(sorted(VALID_EVENTS))}")
            if region is not None and (not isinstance(region, str) or len(region) > 512):
                raise ValueError("code_region must be a string of at most 512 characters")
            if previous_timestamp is not None and timestamp < previous_timestamp:
                add_diagnostic(_diag("clock_regression", line_number, f"{timestamp} follows {previous_timestamp}"))
            previous_timestamp = timestamp
            if len(events) >= max_events:
                add_diagnostic(_diag("event_limit", line_number, f"max_events {max_events} reached"))
                truncated = True
                break
            events.append(Event(timestamp, thread_id, kind, region))
        except (json.JSONDecodeError, ValueError, TypeError, RecursionError) as error:
            add_diagnostic(_diag("malformed_record", line_number, str(error)[:300]))
    if bytes_read >= max_bytes > 0:
        truncated = True
        add_diagnostic(_diag("input_truncated", 0, f"max_bytes {max_bytes} reached"))
    return ParseResult(events, diagnostics, bytes_read, truncated, diagnostics_dropped)
