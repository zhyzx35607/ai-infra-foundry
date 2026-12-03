"""Normalization for the deliberately small Debezium-style input subset.

The input is a JSON-compatible mapping.  It may be a Kafka record wrapper
(``partition``, ``offset``, ``key``, ``value``) or a Debezium envelope directly
with transport metadata beside ``payload``.  Keeping transport identity
separate from Debezium's source coordinates is important: event deduplication
and checkpoints are keyed by the former.
"""

from __future__ import annotations

from dataclasses import dataclass
import hashlib
import json
import math
from typing import Any, Mapping


Scalar = str | int | float | bool | None


class EventNormalizationError(ValueError):
    """An input record is outside the supported, unambiguous event subset."""


@dataclass(frozen=True)
class CDCEvent:
    kind: str
    partition: dict[str, Scalar]
    offset: dict[str, Scalar]
    txid: str | None
    order: int | None
    table: str | None
    op: str | None
    key: dict[str, Scalar]
    after: dict[str, Any] | None
    event_id: str
    event_count: int | None = None


def _is_scalar(value: Any) -> bool:
    return value is None or type(value) in (str, int, float, bool)


def _validate_json_map(value: Any, label: str, *, require_nonempty: bool = False) -> dict[str, Any]:
    if not isinstance(value, Mapping):
        raise EventNormalizationError(f"{label} must be an object")
    result = dict(value)
    if require_nonempty and not result:
        raise EventNormalizationError(f"{label} must not be empty")
    for name, item in result.items():
        if not isinstance(name, str) or not name:
            raise EventNormalizationError(f"{label} field names must be non-empty strings")
        if not _is_scalar(item):
            raise EventNormalizationError(f"{label}.{name} must be a JSON scalar")
        if isinstance(item, float) and not math.isfinite(item):
            raise EventNormalizationError(f"{label}.{name} must be finite")
    return result


def _json_object(value: Any, label: str) -> dict[str, Any]:
    if not isinstance(value, Mapping):
        raise EventNormalizationError(f"{label} must be an object")
    return dict(value)


def _positive_count(value: Any) -> int:
    if type(value) is not int or value < 0:
        raise EventNormalizationError("event_count must be a non-negative integer")
    return value


def _event_id(partition: Mapping[str, Scalar], offset: Mapping[str, Scalar]) -> str:
    encoded = json.dumps(
        [partition, offset], sort_keys=True, separators=(",", ":"), ensure_ascii=False,
        allow_nan=False,
    ).encode("utf-8")
    return hashlib.sha256(encoded).hexdigest()


def _get_partition_offset(record: Mapping[str, Any], source: Mapping[str, Any]) -> tuple[dict[str, Scalar], dict[str, Scalar]]:
    # Top-level transport fields have precedence over source aliases.  Source
    # is intentionally only a fallback for generated streams and compact test
    # fixtures which encode transport identity there.
    source_hint = record.get("source")
    if not isinstance(source_hint, Mapping):
        source_hint = {}
    partition_raw = record.get("partition", source.get("partition", source_hint.get("partition")))
    offset_raw = record.get("offset", source.get("offset", source_hint.get("offset")))
    if partition_raw is None or offset_raw is None:
        raise EventNormalizationError("transport partition and offset are required")
    partition = _validate_json_map(partition_raw, "partition", require_nonempty=True)
    offset = _validate_json_map(offset_raw, "offset", require_nonempty=True)
    return partition, offset


def _key_from(
    record: Mapping[str, Any],
    value: Mapping[str, Any],
    source: Mapping[str, Any],
    before: Any,
    after: Any,
) -> dict[str, Scalar]:
    raw = record.get("key")
    if raw is None:
        raw = value.get("key")
    # Do not infer a key from an entire row.  Without an explicit primary-key
    # declaration there is no reliable way to distinguish key columns from
    # mutable columns, especially for composite keys and delete records.
    if raw is not None:
        return _validate_json_map(raw, "key", require_nonempty=True)

    # Some JSON exports omit the Kafka key.  Falling back to row data is only
    # safe when the primary key columns are declared explicitly.
    fields = record.get("primary_key", value.get("primary_key", source.get("primary_key")))
    if not isinstance(fields, list) or not fields or any(not isinstance(name, str) or not name for name in fields):
        raise EventNormalizationError("record key is required unless primary_key columns are declared")
    if len(set(fields)) != len(fields):
        raise EventNormalizationError("primary_key columns must be unique")
    row = before if before is not None else after
    if not isinstance(row, Mapping):
        raise EventNormalizationError("cannot derive key: row for declared primary_key is unavailable")
    missing = [name for name in fields if name not in row]
    if missing:
        raise EventNormalizationError(f"row is missing declared primary_key fields: {', '.join(missing)}")
    return _validate_json_map({name: row[name] for name in fields}, "key", require_nonempty=True)


def _unwrap(record: Mapping[str, Any]) -> tuple[Mapping[str, Any], Mapping[str, Any], bool]:
    """Return envelope, source and whether the record is a transport tombstone."""
    source_hint = record.get("source")
    if not isinstance(source_hint, Mapping):
        source_hint = {}

    if record.get("type") == "tombstone":
        return {}, source_hint, True
    if "value" in record:
        raw_value = record["value"]
        if raw_value is None:
            return {}, source_hint, True
    elif "payload" in record and record.get("payload") is None:
        return {}, source_hint, True
    else:
        raw_value = record

    if not isinstance(raw_value, Mapping):
        raise EventNormalizationError("record value must be an object or null tombstone")
    envelope: Mapping[str, Any] = raw_value
    if isinstance(raw_value.get("payload"), Mapping):
        envelope = raw_value["payload"]
    source = envelope.get("source", source_hint)
    if not isinstance(source, Mapping):
        raise EventNormalizationError("source must be an object")
    return envelope, source, False


def _transaction(envelope: Mapping[str, Any]) -> Mapping[str, Any] | None:
    transaction = envelope.get("transaction")
    if transaction is None:
        return None
    if not isinstance(transaction, Mapping):
        raise EventNormalizationError("transaction must be an object")
    return transaction


def _txid(transaction: Mapping[str, Any] | None, fallback: Any = None) -> str:
    raw = transaction.get("id") if transaction is not None else fallback
    if not isinstance(raw, (str, int)) or isinstance(raw, bool) or str(raw) == "":
        raise EventNormalizationError("transaction id must be a non-empty string or integer")
    return str(raw)


def _order(transaction: Mapping[str, Any] | None) -> int:
    raw = transaction.get("total_order") if transaction is not None else None
    if type(raw) is not int or raw < 0:
        raise EventNormalizationError("transaction row requires a non-negative integer total_order")
    collection_order = transaction.get("data_collection_order") if transaction is not None else None
    if collection_order is not None and (type(collection_order) is not int or collection_order < 0):
        raise EventNormalizationError("data_collection_order must be a non-negative integer")
    return raw


def normalize_record(record: Mapping[str, Any]) -> CDCEvent:
    """Normalize one wrapped Debezium record or transaction control record.

    Supported row operations are ``c``, ``u``, ``d`` and snapshot ``r``.
    Non-snapshot row operations must carry transaction identity and Debezium's
    globally ordered ``total_order``.  Transaction begin/end records use
    either the explicit ``type`` form or Debezium transaction metadata's
    ``status`` form.  Null Kafka values are represented as distinct tombstones.
    """
    if not isinstance(record, Mapping):
        raise EventNormalizationError("record must be an object")

    envelope, source, tombstone = _unwrap(record)
    partition, offset = _get_partition_offset(record, source)
    event_id = _event_id(partition, offset)

    if tombstone:
        key = _key_from(record, {}, source, None, None)
        return CDCEvent("tombstone", partition, offset, None, None, None, None, key, None, event_id)

    control = record.get("type")
    if control not in ("begin", "end"):
        status = envelope.get("status")
        if isinstance(status, str) and status.upper() in ("BEGIN", "END"):
            control = status.lower()
    if control in ("begin", "end"):
        transaction = envelope.get("transaction")
        if transaction is None:
            transaction = envelope
        if not isinstance(transaction, Mapping):
            raise EventNormalizationError("transaction control metadata must be an object")
        txid = _txid(transaction, envelope.get("id"))
        count = transaction.get("event_count", envelope.get("event_count")) if control == "end" else None
        if count is not None:
            count = _positive_count(count)
        return CDCEvent(control, partition, offset, txid, None, None, None, {}, None, event_id, count)

    op = envelope.get("op")
    if op not in ("c", "u", "d", "r"):
        raise EventNormalizationError(f"unsupported or missing Debezium operation: {op!r}")
    before = envelope.get("before")
    after = envelope.get("after")
    if before is not None and not isinstance(before, Mapping):
        raise EventNormalizationError("before must be an object or null")
    if op in ("c", "u", "r"):
        if not isinstance(after, Mapping):
            raise EventNormalizationError(f"operation {op!r} requires an after object")
        after = dict(after)
    elif after is not None:
        raise EventNormalizationError("delete operation requires after=null")

    table_raw = source.get("table", envelope.get("table", record.get("table")))
    if not isinstance(table_raw, str) or not table_raw:
        raise EventNormalizationError("source table is required")

    key = _key_from(record, envelope, source, before, after)

    if op == "r":
        # Snapshot rows are standalone by definition in this subset; a tx
        # marker would make their relationship and ordering unclear.
        if envelope.get("transaction") is not None:
            raise EventNormalizationError("snapshot records cannot carry transaction metadata")
        return CDCEvent("snapshot", partition, offset, None, None, table_raw, op, key, after, event_id)

    transaction = _transaction(envelope)
    txid = _txid(transaction)
    order = _order(transaction)
    return CDCEvent("row", partition, offset, txid, order, table_raw, op, key, after, event_id)


def parse_json_line(line: str) -> CDCEvent:
    """Decode and normalize one JSONL record with useful line-local errors."""
    try:
        record = json.loads(line)
    except json.JSONDecodeError as exc:
        raise EventNormalizationError(f"invalid JSON: {exc.msg}") from exc
    return normalize_record(record)
