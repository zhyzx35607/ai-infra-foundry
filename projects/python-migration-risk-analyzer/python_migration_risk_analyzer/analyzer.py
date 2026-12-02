"""Graph validation and stable risk findings."""

from __future__ import annotations

from collections import defaultdict

from .model import Diagnostic, Migration


def _finding_key(item: dict[str, object]) -> tuple[str, int, str, str]:
    location = item["location"]
    if not isinstance(location, dict):
        return "", 0, str(item["code"]), str(item["message"])
    return (str(location["file"]), int(location["line"]), str(item["code"]), str(item["message"]))


def analyze(migrations: list[Migration], diagnostics: list[Diagnostic] | None = None) -> dict[str, object]:
    findings: list[dict[str, object]] = [item.as_dict() for item in diagnostics or []]
    grouped: dict[str, list[Migration]] = defaultdict(list)
    for migration in migrations:
        grouped[migration.identifier].append(migration)
    for identifier, entries in sorted(grouped.items()):
        if len(entries) > 1:
            for entry in entries:
                findings.append(Diagnostic("DUPLICATE_IDENTIFIER", f"duplicate migration identifier {identifier!r}",
                                           entry.file, entry.line).as_dict())
    unique = {key: entries[0] for key, entries in grouped.items()}
    adjacency: dict[str, set[str]] = {key: set() for key in unique}
    indegree = {key: 0 for key in unique}
    for migration in migrations:
        for parent in migration.parents:
            if parent not in unique:
                findings.append(Diagnostic("MISSING_PARENT", f"migration {migration.identifier!r} depends on missing {parent!r}",
                                           migration.file, migration.line).as_dict())
            elif migration.identifier in unique and migration.identifier not in adjacency[parent]:
                adjacency[parent].add(migration.identifier)
                indegree[migration.identifier] += 1

        for operation in migration.operations:
            if operation.destructive or operation.irreversible:
                labels = []
                if operation.destructive:
                    labels.append("destructive")
                if operation.irreversible:
                    labels.append("potentially irreversible")
                findings.append({"code": "DESTRUCTIVE_OPERATION" if operation.destructive else "IRREVERSIBLE_OPERATION",
                                 "message": f"{', '.join(labels)} operation {operation.kind}: {operation.evidence}",
                                 "severity": "warning", "location": {"file": migration.file, "line": operation.line},
                                 "migration": migration.identifier, "evidence": operation.evidence,
                                 "operation": operation.kind})

    # Kahn's algorithm identifies all nodes participating in or downstream of cycles.
    remaining = dict(indegree)
    ready = sorted(node for node, degree in remaining.items() if degree == 0)
    visited: list[str] = []
    while ready:
        node = ready.pop(0)
        visited.append(node)
        for child in sorted(adjacency[node]):
            remaining[child] -= 1
            if remaining[child] == 0:
                ready.append(child)
                ready.sort()
    if len(visited) != len(unique):
        cycle_nodes = sorted(set(unique) - set(visited))
        for identifier in cycle_nodes:
            migration = unique[identifier]
            findings.append(Diagnostic("MIGRATION_CYCLE", f"migration {identifier!r} is in or blocked by a dependency cycle",
                                       migration.file, migration.line).as_dict())

    heads = sorted(identifier for identifier, children in adjacency.items() if not children)
    if len(heads) > 1:
        for identifier in heads:
            migration = unique[identifier]
            findings.append(Diagnostic("DIVERGENT_HEAD", f"migration {identifier!r} is one of {len(heads)} independent heads",
                                       migration.file, migration.line, "warning").as_dict())
    findings.sort(key=_finding_key)
    nodes = [{"id": migration.identifier, "file": migration.file, "line": migration.line,
              "parents": list(migration.parents)} for migration in sorted(migrations, key=lambda item: item.identifier)]
    edges = sorted(({"from": parent, "to": migration.identifier} for migration in migrations
                    for parent in migration.parents if parent in unique), key=lambda edge: (edge["from"], edge["to"]))
    return {"findings": findings, "graph": {"nodes": nodes, "edges": edges, "heads": heads},
            "summary": {"migrations": len(migrations), "findings": len(findings), "heads": len(heads)}}
