"""Bounded offline analysis of normalized Python heap snapshots."""

from __future__ import annotations

import json
from collections import defaultdict, deque
from pathlib import Path
from typing import Any

FORMAT_VERSION = 1
MAX_FILE_BYTES = 32 * 1024 * 1024
MAX_OBJECTS = 250_000
MAX_EDGES = 1_000_000


class SnapshotError(ValueError):
    """A snapshot is malformed, inconsistent, or exceeds analyzer limits."""


def load_snapshot(path: str | Path) -> dict[str, Any]:
    source = Path(path)
    if source.stat().st_size > MAX_FILE_BYTES:
        raise SnapshotError(f"snapshot exceeds {MAX_FILE_BYTES} byte limit")
    try:
        data = json.loads(source.read_text(encoding="utf-8"))
    except (UnicodeError, json.JSONDecodeError) as error:
        raise SnapshotError(f"invalid JSON: {error}") from error
    validate_snapshot(data)
    return data


def validate_snapshot(data: Any) -> None:
    if not isinstance(data, dict) or data.get("format") != "python-heap-snapshot" or data.get("version") != FORMAT_VERSION:
        raise SnapshotError("expected python-heap-snapshot format version 1")
    objects = data.get("objects")
    if not isinstance(objects, list) or len(objects) > MAX_OBJECTS:
        raise SnapshotError(f"objects must be a list of at most {MAX_OBJECTS} entries")
    ids: set[str] = set()
    edges = 0
    for item in objects:
        if not isinstance(item, dict):
            raise SnapshotError("each object must be an object")
        oid, typ, size, site = item.get("id"), item.get("type"), item.get("size"), item.get("site")
        if not isinstance(oid, str) or not oid or oid in ids:
            raise SnapshotError("object ids must be unique non-empty strings")
        if not isinstance(typ, str) or not typ or not isinstance(site, str) or not site:
            raise SnapshotError(f"object {oid!r} requires non-empty type and site")
        if not isinstance(size, int) or isinstance(size, bool) or size < 0:
            raise SnapshotError(f"object {oid!r} size must be a non-negative integer")
        refs = item.get("refs", [])
        if not isinstance(refs, list) or any(not isinstance(ref, str) for ref in refs):
            raise SnapshotError(f"object {oid!r} refs must be a list of ids")
        edges += len(refs)
        if edges > MAX_EDGES:
            raise SnapshotError(f"snapshot exceeds {MAX_EDGES} edge limit")
        ids.add(oid)
    for item in objects:
        missing = set(item.get("refs", [])) - ids
        if missing:
            raise SnapshotError(f"object {item['id']!r} references missing object {min(missing)!r}")
    roots = data.get("roots", [])
    if not isinstance(roots, list) or any(not isinstance(root, str) for root in roots):
        raise SnapshotError("roots must be a list of object ids")
    missing_roots = set(roots) - ids
    if missing_roots:
        raise SnapshotError(f"root references missing object {min(missing_roots)!r}")


def _identity(item: dict[str, Any], keys: tuple[str, ...]) -> tuple[Any, ...]:
    return tuple(item[key] for key in keys)


def _dominators(objects: list[dict[str, Any]], roots: list[str]) -> dict[str, set[str]]:
    ids = {item["id"] for item in objects}
    incoming: dict[str, set[str]] = {oid: set() for oid in ids}
    graph = {item["id"]: item.get("refs", []) for item in objects}
    for item in objects:
        for child in item.get("refs", []):
            incoming[child].add(item["id"])
    reachable: set[str] = set()
    queue = deque(root for root in roots if root in ids)
    while queue:
        oid = queue.popleft()
        if oid in reachable:
            continue
        reachable.add(oid)
        queue.extend(graph[oid])
    dom = {oid: ({oid} if oid in roots else set(reachable)) for oid in reachable}
    changed = True
    while changed:
        changed = False
        for oid in reachable:
            if oid in roots:
                continue
            parents = incoming[oid] & reachable
            common = set.intersection(*(dom[parent] for parent in parents)) if parents else set()
            updated = common | {oid}
            if updated != dom[oid]:
                dom[oid] = updated
                changed = True
    return dom


def _immediate_dominators(dominators: dict[str, set[str]], roots: list[str]) -> dict[str, str]:
    immediate: dict[str, str] = {}
    root_set = set(roots)
    for oid, candidates in dominators.items():
        strict = candidates - {oid}
        if oid in root_set or not strict:
            immediate[oid] = oid
            continue
        immediate[oid] = max(strict, key=lambda candidate: len(dominators[candidate]))
    return immediate


def _paths(objects: list[dict[str, Any]], roots: list[str]) -> dict[str, list[str]]:
    graph = {item["id"]: item.get("refs", []) for item in objects}
    paths: dict[str, list[str]] = {}
    queue = deque(([root] for root in roots if root in graph))
    while queue:
        path = queue.popleft()
        oid = path[-1]
        if oid in paths:
            continue
        paths[oid] = path
        for child in sorted(graph[oid]):
            if child not in paths:
                queue.append(path + [child])
    return paths


def diff_snapshots(before: dict[str, Any], after: dict[str, Any], identity_keys: tuple[str, ...] = ("id",)) -> dict[str, Any]:
    validate_snapshot(before)
    validate_snapshot(after)
    allowed = {"id", "type", "site"}
    if not identity_keys or any(key not in allowed for key in identity_keys):
        raise SnapshotError("identity keys must be a non-empty subset of id, type, site")
    old_by_key = {_identity(item, identity_keys): item for item in before["objects"]}
    new_by_key = {_identity(item, identity_keys): item for item in after["objects"]}
    if len(old_by_key) != len(before["objects"]) or len(new_by_key) != len(after["objects"]):
        raise SnapshotError("identity keys are not unique within each snapshot")
    old_keys, new_keys = old_by_key.keys(), new_by_key.keys()
    surviving = old_keys & new_keys
    added = [new_by_key[key] for key in new_keys - old_keys]
    removed = [old_by_key[key] for key in old_keys - new_keys]
    resized = [{"before": old_by_key[key], "after": new_by_key[key]} for key in surviving
               if old_by_key[key]["size"] != new_by_key[key]["size"]]
    growth_objects = [new_by_key[key] for key in surviving if new_by_key[key]["size"] > old_by_key[key]["size"]]
    growth_objects.extend(added)
    def growth_delta(item: dict[str, Any]) -> int:
        key = _identity(item, identity_keys)
        return item["size"] if key not in old_by_key else item["size"] - old_by_key[key]["size"]
    totals: dict[tuple[str, str], int] = defaultdict(int)
    for item in growth_objects:
        delta = growth_delta(item)
        totals[(item["type"], item["site"])] += delta
    roots = after.get("roots", [])
    dominators = _dominators(after["objects"], roots)
    immediate = _immediate_dominators(dominators, roots)
    paths = _paths(after["objects"], roots)
    item_by_id = {item["id"]: item for item in after["objects"]}
    retained: dict[str, int] = defaultdict(int)
    for item in growth_objects:
        root = immediate.get(item["id"])
        if root is not None:
            retained[root] += growth_delta(item)
    roots_report = [{"id": oid, "type": item_by_id[oid]["type"], "site": item_by_id[oid]["site"],
                     "retained_growth": size, "path": paths.get(oid, [oid])}
                    for oid, size in retained.items() if size > 0]
    roots_report.sort(key=lambda row: (-row["retained_growth"], row["type"], row["site"], row["id"]))
    return {"format": "python-heap-diff", "version": 1,
            "counts": {"new": len(added), "removed": len(removed), "surviving": len(surviving), "resized": len(resized)},
            "bytes": {"new": sum(item["size"] for item in added), "removed": sum(item["size"] for item in removed),
                      "net_growth": sum(item["size"] for item in added) - sum(item["size"] for item in removed) +
                      sum(new_by_key[key]["size"] - old_by_key[key]["size"] for key in surviving)},
            "churn_bytes": sum(item["size"] for item in added) + sum(item["size"] for item in removed),
            "growth_by_type_site": [{"type": typ, "site": site, "bytes": size}
                                    for (typ, site), size in sorted(totals.items())],
            "new_objects": sorted((dict(item) for item in added), key=lambda item: str(_identity(item, identity_keys))),
            "removed_objects": sorted((dict(item) for item in removed), key=lambda item: str(_identity(item, identity_keys))),
            "resized_objects": sorted(resized, key=lambda row: str(_identity(row["after"], identity_keys))),
            "retention_roots": roots_report,
            "diagnostics": ["snapshot has no explicit roots; retention paths are unavailable"] if not roots else []}


def compare_files(before_path: str | Path, after_path: str | Path, identity_keys: tuple[str, ...] = ("id",)) -> dict[str, Any]:
    return diff_snapshots(load_snapshot(before_path), load_snapshot(after_path), identity_keys)
