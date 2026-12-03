"""Parse CPython import-time traces and build stable graph/package summaries."""

from __future__ import annotations

import heapq
import json
from collections import defaultdict
from typing import Any

IMPORT_PREFIX = "import time:"


def parse_importtime(stderr: str) -> list[dict[str, Any]]:
    """Parse import-time rows and reconstruct observed importer edges."""
    records: list[dict[str, Any]] = []
    for line in stderr.splitlines():
        if not line.startswith(IMPORT_PREFIX):
            continue
        fields = line[len(IMPORT_PREFIX):].split("|", 2)
        if len(fields) != 3:
            continue
        try:
            self_us = int(fields[0].strip())
            cumulative_us = int(fields[1].strip())
        except ValueError:
            continue
        module_field = fields[2].rstrip()
        module = module_field.strip()
        if not module:
            continue
        padding = len(module_field) - len(module_field.lstrip(" "))
        depth = max(0, (padding - 1) // 2)
        records.append({
            "module": module,
            "self_us": self_us,
            "cumulative_us": cumulative_us,
            "depth": depth,
        })

    # CPython prints a nested import when it returns, before its importer.
    # Walking backward makes the nearest shallower record the active parent.
    stack: list[tuple[int, str]] = []
    for record in reversed(records):
        depth = record["depth"]
        while stack and stack[-1][0] >= depth:
            stack.pop()
        record["parent"] = stack[-1][1] if stack else None
        stack.append((depth, record["module"]))
    return records


def _prefixes(module: str) -> list[str]:
    parts = module.split(".")
    return [".".join(parts[:index]) for index in range(1, len(parts) + 1)]


def _topological_order(
    nodes: set[str], dependencies: dict[str, set[str]]
) -> tuple[list[str], list[list[str]]]:
    """Sort dependencies before importers, condensing any observed cycles."""
    forward = {node: set(dependencies.get(node, set())) & nodes for node in nodes}
    reverse: dict[str, set[str]] = {node: set() for node in nodes}
    for importer, imported_modules in forward.items():
        for imported in imported_modules:
            reverse[imported].add(importer)

    visited: set[str] = set()
    finished: list[str] = []
    for start in sorted(nodes):
        if start in visited:
            continue
        stack: list[tuple[str, bool]] = [(start, False)]
        while stack:
            node, expanded = stack.pop()
            if expanded:
                finished.append(node)
                continue
            if node in visited:
                continue
            visited.add(node)
            stack.append((node, True))
            for child in sorted(forward[node], reverse=True):
                if child not in visited:
                    stack.append((child, False))

    visited.clear()
    components: list[list[str]] = []
    for start in reversed(finished):
        if start in visited:
            continue
        component: list[str] = []
        pending = [start]
        visited.add(start)
        while pending:
            node = pending.pop()
            component.append(node)
            for parent in sorted(reverse[node], reverse=True):
                if parent not in visited:
                    visited.add(parent)
                    pending.append(parent)
        components.append(sorted(component))

    component_of = {
        node: index
        for index, component in enumerate(components)
        for node in component
    }
    component_dependencies: dict[int, set[int]] = {
        index: set() for index in range(len(components))
    }
    indegree = [0] * len(components)
    # reverse edges point from dependency to importer, which is the desired order.
    for dependency, importers in reverse.items():
        source = component_of[dependency]
        for importer in importers:
            target = component_of[importer]
            if source != target and target not in component_dependencies[source]:
                component_dependencies[source].add(target)
                indegree[target] += 1

    ready = [
        (components[index][0], index)
        for index, degree in enumerate(indegree)
        if degree == 0
    ]
    heapq.heapify(ready)
    order: list[str] = []
    while ready:
        _, index = heapq.heappop(ready)
        order.extend(components[index])
        for target in sorted(component_dependencies[index], key=lambda item: components[item][0]):
            indegree[target] -= 1
            if indegree[target] == 0:
                heapq.heappush(ready, (components[target][0], target))

    cycles = [
        component
        for component in components
        if len(component) > 1 or component[0] in forward[component[0]]
    ]
    cycles.sort(key=lambda component: component[0])
    return order, cycles


def aggregate_samples(samples: list[dict[str, Any]]) -> dict[str, Any]:
    module_observations: dict[str, list[tuple[str, int, dict[str, Any]]]] = defaultdict(list)
    call_totals: dict[str, dict[str, int]] = defaultdict(
        lambda: {
            "cold_calls": 0,
            "cached_calls": 0,
            "cold_time_us": 0,
            "cached_time_us": 0,
        }
    )
    call_samples: dict[str, set[str]] = defaultdict(set)
    edge_samples: dict[tuple[str, str], set[str]] = defaultdict(set)
    edge_observations: dict[tuple[str, str], int] = defaultdict(int)
    target_observations: dict[str, list[tuple[int, int]]] = defaultdict(list)
    side_effect_samples: dict[str, dict[str, Any]] = {}
    sample_targets = {
        f"{sample['target']}#{sample['repeat']}": sample["target"]
        for sample in samples
    }

    for sample in samples:
        sample_id = f"{sample['target']}#{sample['repeat']}"
        for record in sample.get("modules", []):
            module_observations[record["module"]].append((sample["target"], sample["repeat"], record))
            parent = record.get("parent")
            if isinstance(parent, str):
                edge = (parent, record["module"])
                edge_samples[edge].add(sample_id)
                edge_observations[edge] += 1
        for row in sample.get("import_calls", []):
            module = row.get("module")
            if not isinstance(module, str):
                continue
            totals = call_totals[module]
            for field in ("cold_calls", "cached_calls", "cold_time_us", "cached_time_us"):
                value = row.get(field, 0)
                if isinstance(value, int) and value >= 0:
                    totals[field] += value
            call_samples[module].add(sample_id)
        elapsed = sample.get("target_elapsed_us")
        if isinstance(elapsed, int) and elapsed >= 0:
            target_observations[sample["target"]].append((sample["repeat"], elapsed))
        for event in sample.get("audit", {}).get("events", []):
            if not isinstance(event, dict):
                continue
            key = json.dumps(event, sort_keys=True, separators=(",", ":"))
            row = side_effect_samples.setdefault(
                key,
                {"event": event, "sample_ids": set(), "observations": 0},
            )
            row["sample_ids"].add(sample_id)
            row["observations"] += 1

    module_rows: list[dict[str, Any]] = []
    module_self_totals: dict[str, int] = {}
    module_repeat_totals: dict[str, int] = {}
    for module in sorted(module_observations):
        observations = module_observations[module]
        self_values = [row[2]["self_us"] for row in observations]
        cumulative_values = [row[2]["cumulative_us"] for row in observations]
        observed_samples = {f"{target}#{repeat}" for target, repeat, _ in observations}
        by_target_repeat: dict[tuple[str, int], int] = defaultdict(int)
        parents: set[str] = set()
        for target, repeat, row in observations:
            by_target_repeat[(target, repeat)] += row["self_us"]
            if isinstance(row.get("parent"), str):
                parents.add(row["parent"])
        repeated_self_us = sum(
            value
            for (_, repeat), value in by_target_repeat.items()
            if repeat > 1
        )
        module_repeat_totals[module] = repeated_self_us
        self_total = sum(self_values)
        module_self_totals[module] = self_total
        call = call_totals[module]
        module_rows.append({
            "module": module,
            "self_total_us": self_total,
            "self_mean_us": round(self_total / len(self_values)),
            "self_min_us": min(self_values),
            "self_max_us": max(self_values),
            "cumulative_total_us": sum(cumulative_values),
            "cumulative_mean_us": round(sum(cumulative_values) / len(cumulative_values)),
            "repeat_self_us": repeated_self_us,
            "observations": len(observations),
            "sample_count": len(observed_samples),
            "parents": sorted(parents),
            "cold_import_calls": call["cold_calls"],
            "cached_import_calls": call["cached_calls"],
            "cold_import_time_us": call["cold_time_us"],
            "cached_import_time_us": call["cached_time_us"],
        })

    dependencies: dict[str, set[str]] = defaultdict(set)
    edge_rows = []
    for importer, imported in sorted(edge_samples):
        dependencies[importer].add(imported)
        edge_rows.append({
            "importer": importer,
            "imported": imported,
            "sample_count": len(edge_samples[(importer, imported)]),
            "observations": edge_observations[(importer, imported)],
        })
    module_names = set(module_observations)
    topological_order, cycles = _topological_order(module_names, dependencies)

    reachable_cache: dict[str, set[str]] = {}
    for start in sorted(module_names):
        reached = {start}
        pending = [start]
        while pending:
            current = pending.pop()
            for dependency in dependencies.get(current, set()):
                if dependency in module_names and dependency not in reached:
                    reached.add(dependency)
                    pending.append(dependency)
        reachable_cache[start] = reached

    packages: dict[str, set[str]] = {}
    call_module_names = set(call_totals)
    attributed_modules = module_names | call_module_names
    for module in attributed_modules:
        for package in _prefixes(module):
            packages.setdefault(package, set()).add(module)
    package_rows = []
    for package, members in sorted(packages.items()):
        timed_members = members & module_names
        call_members = members & call_module_names
        reachable = (
            set().union(*(reachable_cache[module] for module in timed_members))
            if timed_members
            else set()
        )
        sample_ids = {
            f"{target}#{repeat}"
            for module in timed_members
            for target, repeat, _ in module_observations[module]
        }
        for module in call_members:
            sample_ids.update(call_samples[module])
        package_rows.append({
            "package": package,
            "modules": len(members),
            "sample_count": len(sample_ids),
            "self_total_us": sum(module_self_totals.get(module, 0) for module in timed_members),
            "cumulative_total_us": sum(module_self_totals[module] for module in reachable),
            "repeat_self_us": sum(module_repeat_totals.get(module, 0) for module in timed_members),
            "cold_import_calls": sum(call_totals[module]["cold_calls"] for module in call_members),
            "cached_import_calls": sum(call_totals[module]["cached_calls"] for module in call_members),
            "cold_import_time_us": sum(call_totals[module]["cold_time_us"] for module in call_members),
            "cached_import_time_us": sum(call_totals[module]["cached_time_us"] for module in call_members),
        })

    target_rows = []
    for target, observations in sorted(target_observations.items()):
        ordered = sorted(observations)
        values = [elapsed for _, elapsed in ordered]
        target_rows.append({
            "target": target,
            "sample_count": len(values),
            "total_us": sum(values),
            "mean_us": round(sum(values) / len(values)),
            "min_us": min(values),
            "max_us": max(values),
            "repeat_total_us": sum(elapsed for repeat, elapsed in ordered if repeat > 1),
        })

    repeated_import_rows = [
        {
            "module": module,
            "cached_calls": row["cached_calls"],
            "cached_time_us": row["cached_time_us"],
            "samples": len(call_samples[module]),
        }
        for module, row in sorted(call_totals.items())
        if row["cached_calls"]
    ]
    return {
        "modules": module_rows,
        "edges": edge_rows,
        "packages": package_rows,
        "topological_order": topological_order,
        "cycles": cycles,
        "target_timings": target_rows,
        "import_calls": [
            {"module": module, **call_totals[module], "sample_count": len(call_samples[module])}
            for module in sorted(call_totals)
        ],
        "repeated_imports": repeated_import_rows,
        "side_effects": [
            {
                **side_effect_samples[key]["event"],
                "samples": len(side_effect_samples[key]["sample_ids"]),
                "observations": side_effect_samples[key]["observations"],
                "targets": sorted({
                    sample_targets[sample_id]
                    for sample_id in side_effect_samples[key]["sample_ids"]
                }),
            }
            for key in sorted(side_effect_samples)
        ],
    }
