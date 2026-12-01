"""Structural plan comparison and regression diagnostics."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from .planner import PlanNode


@dataclass(frozen=True)
class Rule:
    name: str = "scan_replaces_search"
    severity: str = "error"


def flatten(nodes: list[PlanNode]) -> list[PlanNode]:
    result: list[PlanNode] = []
    for node in nodes:
        result.append(node)
        result.extend(flatten(node.children))
    return result


def compare(baseline: list[PlanNode], candidate: list[PlanNode], *,
            rules: tuple[Rule, ...] = (Rule(),), source: str = "candidate") -> dict[str, Any]:
    """Compare access paths by table identity, ignoring volatile node ids/details."""
    before = {n.table: n for n in flatten(baseline) if n.table and n.access}
    after = {n.table: n for n in flatten(candidate) if n.table and n.access}
    diagnostics: list[dict[str, Any]] = []
    for rule in rules:
        if rule.name != "scan_replaces_search":
            raise ValueError(f"unknown regression rule: {rule.name}")
        for table, old in before.items():
            new = after.get(table)
            if old.access == "search" and new is not None and new.access == "scan":
                diagnostics.append({
                    "rule": rule.name, "severity": rule.severity,
                    "message": f"full scan replaces indexed search on {table}",
                    "source": source, "location": {"node_id": new.node_id, "table": table},
                })
    return {"equivalent": not diagnostics, "diagnostics": diagnostics}
