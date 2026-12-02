"""Strict, resource-bounded parser for the heap snapshot interchange format."""

from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Any, TextIO


class SnapshotError(ValueError):
    """Invalid or over-budget snapshot input."""


@dataclass(frozen=True)
class HeapObject:
    id: str
    type: str
    size: int


@dataclass(frozen=True)
class Snapshot:
    roots: tuple[str, ...]
    objects: dict[str, HeapObject]
    references: dict[str, tuple[str, ...]]
    truncated: bool = False
    allocations: dict[str, int] | None = None
    frees: dict[str, int] | None = None


def _nonnegative_int(value: Any, label: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise SnapshotError(f"{label} must be a non-negative integer")
    return value


def _records(value: Any, label: str, limit: int) -> list[Any]:
    if not isinstance(value, list):
        raise SnapshotError(f"{label} must be an array")
    if len(value) > limit:
        raise SnapshotError(f"{label} exceeds record limit {limit}")
    return value


def parse_snapshot(data: Any, *, max_records: int = 1_000_000) -> Snapshot:
    if not isinstance(data, dict) or data.get("format") != "python-heap-snapshot-v1":
        raise SnapshotError("format must be 'python-heap-snapshot-v1'")
    objects_list = _records(data.get("objects"), "objects", max_records)
    refs_list = _records(data.get("references"), "references", max_records)
    roots = data.get("roots", [])
    if not isinstance(roots, list) or len(roots) > max_records:
        raise SnapshotError("roots must be an array within the record limit")
    objects: dict[str, HeapObject] = {}
    for i, raw in enumerate(objects_list):
        if not isinstance(raw, dict):
            raise SnapshotError(f"objects[{i}] must be an object")
        object_id, type_name = raw.get("id"), raw.get("type")
        if not isinstance(object_id, str) or not object_id or not isinstance(type_name, str) or not type_name:
            raise SnapshotError(f"objects[{i}] requires non-empty string id and type")
        if object_id in objects:
            raise SnapshotError(f"duplicate object id: {object_id}")
        objects[object_id] = HeapObject(object_id, type_name, _nonnegative_int(raw.get("size"), f"objects[{i}].size"))
    adjacency: dict[str, list[str]] = {key: [] for key in objects}
    for i, raw in enumerate(refs_list):
        if not isinstance(raw, dict) or not isinstance(raw.get("from"), str) or not isinstance(raw.get("to"), str):
            raise SnapshotError(f"references[{i}] requires string from and to")
        source, target = raw["from"], raw["to"]
        if source not in objects:
            raise SnapshotError(f"reference source is missing: {source}")
        adjacency[source].append(target)
    for root in roots:
        if not isinstance(root, str) or not root:
            raise SnapshotError("roots entries must be non-empty strings")
    truncated = data.get("truncated", False)
    if not isinstance(truncated, bool):
        raise SnapshotError("truncated must be boolean")
    def event_counts(name: str) -> dict[str, int] | None:
        raw_counts = data.get(name)
        if raw_counts is None:
            return None
        if not isinstance(raw_counts, dict):
            raise SnapshotError(f"{name} must be an object mapping type names to counts")
        return {str(k): _nonnegative_int(v, f"{name}.{k}") for k, v in raw_counts.items()}
    return Snapshot(tuple(roots), objects, {k: tuple(v) for k, v in adjacency.items()}, truncated, event_counts("allocations"), event_counts("frees"))


def load_snapshot(source: str | Path | TextIO, *, max_bytes: int = 64 * 1024 * 1024, max_records: int = 1_000_000) -> Snapshot:
    if hasattr(source, "read"):
        raw = source.read(max_bytes + 1)  # type: ignore[union-attr]
    else:
        with Path(source).open("rb") as stream:
            raw = stream.read(max_bytes + 1)
    if isinstance(raw, str):
        encoded = raw.encode("utf-8")
        if len(encoded) > max_bytes:
            raise SnapshotError(f"input exceeds byte limit {max_bytes}")
        text = raw
    else:
        if len(raw) > max_bytes:
            raise SnapshotError(f"input exceeds byte limit {max_bytes}")
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError as exc:
            raise SnapshotError("input must be UTF-8 JSON") from exc
    try:
        return parse_snapshot(json.loads(text), max_records=max_records)
    except json.JSONDecodeError as exc:
        raise SnapshotError(f"invalid JSON: {exc.msg}") from exc
