"""Graph reachability, retaining paths, and snapshot differ."""

from __future__ import annotations

from collections import deque
from typing import Any

from .parser import Snapshot


def _reachable(snapshot: Snapshot, max_nodes: int, max_edges: int) -> tuple[set[str], dict[str, str | None], int, bool]:
    seen: set[str] = set()
    parent: dict[str, str | None] = {}
    queue: deque[str] = deque()
    for root in snapshot.roots:
        if root in snapshot.objects and root not in seen:
            seen.add(root)
            parent[root] = None
            queue.append(root)
    edges = 0
    limited = False
    while queue:
        node = queue.popleft()
        for target in snapshot.references.get(node, ()):
            if edges >= max_edges:
                limited = True
                return seen, parent, edges, limited
            edges += 1
            if target in snapshot.objects and target not in seen:
                if len(seen) >= max_nodes:
                    limited = True
                    return seen, parent, edges, limited
                seen.add(target)
                parent[target] = node
                queue.append(target)
    return seen, parent, edges, limited


def _path(object_id: str, parent: dict[str, str | None]) -> list[str]:
    result = [object_id]
    current = parent[object_id]
    while current is not None:
        result.append(current)
        current = parent[current]
    result.reverse()
    return result


def analyze(snapshot: Snapshot, *, previous: Snapshot | None = None, max_nodes: int = 1_000_000, max_edges: int = 5_000_000, selected: tuple[str, ...] = ()) -> dict[str, Any]:
    reachable, parent, visited_edges, limited = _reachable(snapshot, max_nodes, max_edges)
    current_types: dict[str, dict[str, int]] = {}
    retained_types: dict[str, dict[str, int]] = {}
    for object_id, obj in snapshot.objects.items():
        total = current_types.setdefault(obj.type, {"count": 0, "bytes": 0})
        total["count"] += 1
        total["bytes"] += obj.size
        if object_id in reachable:
            retained = retained_types.setdefault(obj.type, {"count": 0, "bytes": 0})
            retained["count"] += 1
            retained["bytes"] += obj.size
    deltas: dict[str, dict[str, int]] = {}
    churn: dict[str, dict[str, int]] = {}
    if previous is not None:
        previous_totals: dict[str, dict[str, int]] = {}
        previous_reachable, _, _, previous_limited = _reachable(previous, max_nodes, max_edges)
        previous_retained: dict[str, dict[str, int]] = {}
        for object_id, obj in previous.objects.items():
            row = previous_totals.setdefault(obj.type, {"count": 0, "bytes": 0})
            row["count"] += 1
            row["bytes"] += obj.size
            if object_id in previous_reachable:
                row = previous_retained.setdefault(obj.type, {"count": 0, "bytes": 0})
                row["count"] += 1
                row["bytes"] += obj.size
        for type_name in sorted(set(current_types) | set(previous_totals) | set(retained_types) | set(previous_retained)):
            now, before = current_types.get(type_name, {"count": 0, "bytes": 0}), previous_totals.get(type_name, {"count": 0, "bytes": 0})
            kept, old_kept = retained_types.get(type_name, {"count": 0, "bytes": 0}), previous_retained.get(type_name, {"count": 0, "bytes": 0})
            deltas[type_name] = {"count": now["count"] - before["count"], "bytes": now["bytes"] - before["bytes"], "retained_count": kept["count"] - old_kept["count"], "retained_bytes": kept["bytes"] - old_kept["bytes"]}
            churn[type_name] = {"allocations": (snapshot.allocations or {}).get(type_name, 0), "frees": (snapshot.frees or {}).get(type_name, 0)}
    paths = {object_id: _path(object_id, parent) if object_id in reachable else None for object_id in sorted(selected)}
    missing_edges = sum(target not in snapshot.objects for targets in snapshot.references.values() for target in targets)
    missing_roots = sum(root not in snapshot.objects for root in snapshot.roots)
    uncertainty: list[str] = []
    if snapshot.truncated:
        uncertainty.append("snapshot_marked_truncated")
    if missing_edges:
        uncertainty.append("missing_reference_targets")
    if missing_roots:
        uncertainty.append("missing_roots")
    if limited:
        uncertainty.append("current_traversal_budget_exhausted")
    if previous is not None and previous_limited:
        uncertainty.append("previous_traversal_budget_exhausted")
    return {
        "format": "python-heap-retention-report-v1",
        "complete": not uncertainty,
        "diagnostics": {"uncertainty": uncertainty, "missing_reference_count": missing_edges, "missing_root_count": missing_roots, "visited_nodes": len(reachable), "visited_edges": visited_edges, "traversal_limited": limited},
        "objects": {"count": len(snapshot.objects), "bytes": sum(obj.size for obj in snapshot.objects.values()), "reachable_count": len(reachable), "reachable_bytes": sum(snapshot.objects[key].size for key in reachable)},
        "types": {key: current_types[key] for key in sorted(current_types)},
        "retained_types": {key: retained_types[key] for key in sorted(retained_types)},
        "selected_paths": paths,
        "diff": {"types": deltas, "churn": churn} if previous is not None else None,
    }
