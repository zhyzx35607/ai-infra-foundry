"""Capture and normalize SQLite query plans."""

from __future__ import annotations

import re
import sqlite3
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any

_INDEX = re.compile(r"\b(?:USING\s+(?:COVERING\s+)?INDEX)\s+([\w.\"`\[\]-]+)", re.IGNORECASE)
_TABLE = re.compile(r"\b(?:SCAN|SEARCH)\s+([\w.\"`\[\]-]+)", re.IGNORECASE)


@dataclass
class PlanNode:
    node_id: int
    parent_id: int
    detail: str
    operation: str
    table: str | None = None
    index: str | None = None
    access: str | None = None
    join: bool = False
    temporary_sort: bool = False
    children: list[PlanNode] = field(default_factory=list)

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)


def normalize(rows: list[tuple[int, int, int, str]]) -> list[PlanNode]:
    """Parse SQLite's four-column EQP rows into a parent-linked typed forest."""
    nodes: dict[int, PlanNode] = {}
    ordered: list[PlanNode] = []
    for node_id, parent, _unused, detail in rows:
        upper = detail.upper()
        access = "search" if "SEARCH " in upper else "scan" if "SCAN " in upper else None
        table_match, index_match = _TABLE.search(detail), _INDEX.search(detail)
        operation = (
            "temporary_sort" if "USE TEMP B-TREE" in upper else
            "join" if "JOIN" in upper or "LOOP" in upper else
            "access" if access else "other"
        )
        node = PlanNode(
            node_id, parent, detail, operation,
            _clean_identifier(table_match.group(1)) if table_match else None,
            _clean_identifier(index_match.group(1)) if index_match else None,
            access, access is not None, "USE TEMP B-TREE" in upper,
        )
        nodes[node_id] = node
        ordered.append(node)
    roots: list[PlanNode] = []
    for node in ordered:
        parent = nodes.get(node.parent_id)
        if parent is None or parent is node:
            roots.append(node)
        else:
            parent.children.append(node)
    return roots


def _clean_identifier(value: str) -> str:
    return value.strip('"`[]')


def capture(database: str | Path, query: str, *, max_query_bytes: int = 65536,
            timeout: float = 5.0) -> list[PlanNode]:
    """Execute only a bounded, read-only EXPLAIN QUERY PLAN request."""
    encoded = query.encode("utf-8")
    if not query.strip() or len(encoded) > max_query_bytes:
        raise ValueError("query is empty or exceeds the configured byte limit")
    uri = Path(database).resolve().as_uri() + "?mode=ro"
    connection = sqlite3.connect(uri, uri=True, timeout=timeout)
    try:
        connection.setlimit(sqlite3.SQLITE_LIMIT_SQL_LENGTH, max_query_bytes)
        connection.set_progress_handler(lambda: 1, 100_000)
        rows = connection.execute("EXPLAIN QUERY PLAN " + query).fetchall()
        if len(rows) > 10_000:
            raise ValueError("query plan exceeds 10000 nodes")
        return normalize(rows)
    finally:
        connection.close()
